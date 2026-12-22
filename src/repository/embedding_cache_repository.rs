use std::collections::HashMap;

use sqlx::{PgPool, Postgres, QueryBuilder};

#[derive(sqlx::FromRow)]
struct CachedEmbeddingRow {
    content_hash: String,
    embedding: pgvector::Vector,
}

/// Maximum number of rows bound into a single bulk INSERT statement.
const UPSERT_BATCH_SIZE: usize = 500;

/// Look up cached chunk embeddings in PostgreSQL for the given model, dimension, and content hashes.
pub async fn get_cached_embeddings(
    pool: &PgPool,
    model_name: &str,
    dimension: i32,
    hashes: &[String],
) -> Result<HashMap<String, Vec<f32>>, sqlx::Error> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query_as::<_, CachedEmbeddingRow>(
        "SELECT content_hash, embedding
         FROM embedding_cache
         WHERE model_name = $1 AND dimension = $2 AND content_hash = ANY($3)",
    )
    .bind(model_name)
    .bind(dimension)
    .bind(hashes)
    .fetch_all(pool)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        map.insert(row.content_hash, row.embedding.to_vec());
    }
    Ok(map)
}

/// Store newly computed chunk embeddings in PostgreSQL so future re-indexes reuse them.
///
/// Rows are written in bulk (chunked single-statement inserts) instead of one
/// round trip per vector. `ON CONFLICT DO UPDATE` self-heals any stale vector
/// stored under the same key.
pub async fn upsert_cached_embeddings(
    pool: &PgPool,
    model_name: &str,
    dimension: i32,
    entries: &[(String, Vec<f32>)],
) -> Result<(), sqlx::Error> {
    if entries.is_empty() {
        return Ok(());
    }

    for batch in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO embedding_cache (content_hash, model_name, dimension, embedding) ",
        );
        qb.push_values(batch, |mut row, (hash, vector)| {
            row.push_bind(hash)
                .push_bind(model_name)
                .push_bind(dimension)
                .push_bind(pgvector::Vector::from(vector.clone()));
        });
        qb.push(
            " ON CONFLICT (content_hash, model_name, dimension) DO UPDATE \
             SET embedding = EXCLUDED.embedding, created_at = NOW()",
        );
        qb.build().execute(pool).await?;
    }

    Ok(())
}
