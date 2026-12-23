use std::collections::HashMap;

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::models::chunk::Chunk;

/// Enriched retrieval result joined with source document metadata and ranking scores.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize, serde::Deserialize)]
pub struct RetrievedChunk {
    #[allow(dead_code)]
    pub chunk_id: Uuid,
    pub document_id: Uuid,
    pub file_name: String,
    #[allow(dead_code)]
    pub file_path: String,
    pub file_type: Option<String>,
    pub chunk_index: i32,
    pub content: String,
    pub section_label: Option<String>,
    pub heading: Option<String>,
    pub vector_distance: Option<f64>,
    #[allow(dead_code)]
    pub fts_rank: Option<f64>,
    pub rrf_score: f64,
}

#[derive(Debug, Clone, Default)]
pub struct SearchFilters<'a> {
    pub file_type: Option<&'a str>,
    pub path_prefix: Option<&'a str>,
    pub max_cosine_distance: Option<f64>,
}

/// Hybrid retrieval combining dense vector search (pgvector cosine distance)
/// and lexical full-text search (PostgreSQL `tsvector` + `websearch_to_tsquery`)
/// fused via Reciprocal Rank Fusion (RRF), joined with `documents` for source citations.
pub async fn hybrid_search_chunks(
    pool: &PgPool,
    query_embedding: Vec<f32>,
    query_text: &str,
    candidates: i64,
    rrf_k: f64,
    filters: &SearchFilters<'_>,
) -> Result<Vec<RetrievedChunk>, sqlx::Error> {
    let query_vector = pgvector::Vector::from(query_embedding);
    let path_pattern = filters.path_prefix.map(|p| {
        let trimmed = p.trim_end_matches('/');
        format!(
            "{}/%",
            trimmed
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
    });

    let results = sqlx::query_as::<_, RetrievedChunk>(
        "WITH vector_hits AS (
            SELECT
                c.id AS chunk_id,
                (c.embedding <=> $1) AS vector_distance,
                ROW_NUMBER() OVER (ORDER BY c.embedding <=> $1 ASC) AS v_rank
            FROM chunks c
            JOIN documents d ON d.id = c.document_id
            WHERE d.status = 'indexed'
              AND ($4::text IS NULL OR d.file_type = $4)
              AND ($5::text IS NULL OR d.file_path LIKE $5 ESCAPE '\\')
              AND ($6::double precision IS NULL OR (c.embedding <=> $1) <= $6)
            ORDER BY c.embedding <=> $1 ASC
            LIMIT $3
        ),
        fts_hits AS (
            SELECT
                c.id AS chunk_id,
                (
                    ts_rank_cd(c.search_vector, websearch_to_tsquery('english', $2))
                    + ts_rank_cd(c.search_vector, websearch_to_tsquery('simple', $2))
                )::double precision AS fts_rank,
                ROW_NUMBER() OVER (
                    ORDER BY (
                        ts_rank_cd(c.search_vector, websearch_to_tsquery('english', $2))
                        + ts_rank_cd(c.search_vector, websearch_to_tsquery('simple', $2))
                    ) DESC
                ) AS f_rank
            FROM chunks c
            JOIN documents d ON d.id = c.document_id
            WHERE length(trim($2)) > 0
              AND d.status = 'indexed'
              AND (
                  c.search_vector @@ websearch_to_tsquery('english', $2)
                  OR c.search_vector @@ websearch_to_tsquery('simple', $2)
              )
              AND ($4::text IS NULL OR d.file_type = $4)
              AND ($5::text IS NULL OR d.file_path LIKE $5 ESCAPE '\\')
            ORDER BY fts_rank DESC
            LIMIT $3
        ),
        fused AS (
            SELECT
                COALESCE(v.chunk_id, f.chunk_id) AS chunk_id,
                v.vector_distance,
                f.fts_rank,
                (COALESCE(1.0 / ($7 + v.v_rank), 0.0) + COALESCE(1.0 / ($7 + f.f_rank), 0.0))::double precision AS rrf_score
            FROM vector_hits v
            FULL OUTER JOIN fts_hits f ON v.chunk_id = f.chunk_id
        )
        SELECT
            c.id AS chunk_id,
            c.document_id,
            d.file_name,
            d.file_path,
            d.file_type,
            c.chunk_index,
            c.content,
            c.section_label,
            c.heading,
            COALESCE(fused.vector_distance, (c.embedding <=> $1)) AS vector_distance,
            fused.fts_rank,
            fused.rrf_score
        FROM fused
        JOIN chunks c ON c.id = fused.chunk_id
        JOIN documents d ON d.id = c.document_id
        WHERE d.status = 'indexed'
          AND ($6::double precision IS NULL OR (c.embedding <=> $1) <= $6)
        ORDER BY fused.rrf_score DESC, fused.vector_distance ASC NULLS LAST
        LIMIT $3",
    )
    .bind(query_vector)
    .bind(query_text)
    .bind(candidates)
    .bind(filters.file_type)
    .bind(path_pattern)
    .bind(filters.max_cosine_distance)
    .bind(rrf_k)
    .fetch_all(pool)
    .await?;

    Ok(results)
}

#[derive(Debug, sqlx::FromRow)]
struct SemanticScoreRow {
    chunk_id: Uuid,
    semantic_score: f64,
}

/// Compute cosine similarity between a query embedding and the stored embeddings
/// for the requested chunks. Used by the semantic reranker for candidates whose
/// score is not yet in the score cache.
pub async fn semantic_scores_for_chunks(
    pool: &PgPool,
    query_embedding: &[f32],
    chunk_ids: &[Uuid],
) -> Result<HashMap<Uuid, f64>, sqlx::Error> {
    if chunk_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query_vector = pgvector::Vector::from(query_embedding.to_vec());
    let rows = sqlx::query_as::<_, SemanticScoreRow>(
        "SELECT id AS chunk_id,
                (1.0 - (embedding <=> $1))::double precision AS semantic_score
         FROM chunks
         WHERE id = ANY($2)",
    )
    .bind(query_vector)
    .bind(chunk_ids)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| (row.chunk_id, row.semantic_score.clamp(-1.0, 1.0)))
        .collect())
}

/// Apply a soft per-document diversity cap so one long file does not crowd out
/// other relevant sources. If fewer than `limit` chunks pass the cap, fill the
/// remaining slots with the next-highest-scoring skipped chunks.
pub fn diversify_results(
    candidates: Vec<RetrievedChunk>,
    limit: usize,
    max_per_doc: usize,
) -> Vec<RetrievedChunk> {
    if limit == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let cap = max_per_doc.max(1);
    let mut counts: HashMap<Uuid, usize> = HashMap::new();
    let mut selected = Vec::with_capacity(limit.min(candidates.len()));
    let mut deferred = Vec::new();

    for chunk in candidates {
        let count = counts.entry(chunk.document_id).or_insert(0);
        if *count < cap {
            *count += 1;
            selected.push(chunk);
            if selected.len() == limit {
                return selected;
            }
        } else {
            deferred.push(chunk);
        }
    }

    for chunk in deferred {
        if selected.len() == limit {
            break;
        }
        selected.push(chunk);
    }

    selected
}

/// Pure Reciprocal Rank Fusion helper for offline ranking tests and evals.
#[allow(dead_code)]
pub fn compute_rrf_score(vector_rank: Option<usize>, fts_rank: Option<usize>, k: f64) -> f64 {
    let v = vector_rank.map(|r| 1.0 / (k + r as f64)).unwrap_or(0.0);
    let f = fts_rank.map(|r| 1.0 / (k + r as f64)).unwrap_or(0.0);
    v + f
}

// Get all chunks belonging to a document
pub async fn get_chunks_by_document_id(
    id: &Uuid,
    pool: &PgPool,
) -> Result<Vec<Chunk>, sqlx::Error> {
    let chunks = sqlx::query_as::<_, Chunk>(
        "SELECT id, document_id, chunk_index, content, content_hash, section_label, heading, embedding
         FROM chunks
         WHERE document_id = $1
         ORDER BY chunk_index ASC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;

    Ok(chunks)
}

pub async fn delete_chunks_by_document_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    document_id: &Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM chunks WHERE document_id = $1")
        .bind(document_id)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

pub async fn insert_chunk_tx(
    tx: &mut Transaction<'_, Postgres>,
    chunk: &Chunk,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chunks
         (id, document_id, chunk_index, content, content_hash, section_label, heading, embedding)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(chunk.id)
    .bind(chunk.document_id)
    .bind(chunk.chunk_index)
    .bind(&chunk.content)
    .bind(&chunk.content_hash)
    .bind(&chunk.section_label)
    .bind(&chunk.heading)
    .bind(&chunk.embedding)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_chunk(doc_id: Uuid, idx: i32, score: f64) -> RetrievedChunk {
        RetrievedChunk {
            chunk_id: Uuid::new_v4(),
            document_id: doc_id,
            file_name: format!("{}.pdf", idx),
            file_path: format!("c:/assistant/{}.pdf", idx),
            file_type: Some("pdf".to_string()),
            chunk_index: idx,
            content: "sample".to_string(),
            section_label: None,
            heading: None,
            vector_distance: Some(0.2),
            fts_rank: Some(0.5),
            rrf_score: score,
        }
    }

    #[test]
    fn diversify_caps_per_doc_and_backfills_if_needed() {
        let doc_a = Uuid::new_v4();
        let doc_b = Uuid::new_v4();
        let candidates = vec![
            make_chunk(doc_a, 0, 0.9),
            make_chunk(doc_a, 1, 0.8),
            make_chunk(doc_a, 2, 0.7),
            make_chunk(doc_b, 0, 0.6),
        ];

        // Limit 3, max 1 per doc => takes doc_a#0, doc_b#0, then backfills doc_a#1.
        let picked = diversify_results(candidates, 3, 1);
        assert_eq!(picked.len(), 3);
        assert_eq!(picked[0].document_id, doc_a);
        assert_eq!(picked[0].chunk_index, 0);
        assert_eq!(picked[1].document_id, doc_b);
        assert_eq!(picked[2].document_id, doc_a);
        assert_eq!(picked[2].chunk_index, 1);
    }

    #[test]
    fn rrf_rewards_dual_signal_hits() {
        let both = compute_rrf_score(Some(2), Some(2), 60.0);
        let vector_only = compute_rrf_score(Some(1), None, 60.0);
        assert!(both > vector_only);
    }
}
