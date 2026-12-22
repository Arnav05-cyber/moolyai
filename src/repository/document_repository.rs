use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::models::document::{Document, DocumentSummary};

const DOC_COLUMNS: &str = "id, file_name, file_path, file_hash, file_type, parser_version, status, last_error, page_count, created_at, updated_at";

pub async fn get_document_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Document>, sqlx::Error> {
    let sql = format!("SELECT {} FROM documents WHERE id = $1", DOC_COLUMNS);
    let document = sqlx::query_as::<_, Document>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?;

    Ok(document)
}

pub async fn get_document_by_path(
    path: &str,
    pool: &PgPool,
) -> Result<Option<Document>, sqlx::Error> {
    let sql = format!("SELECT {} FROM documents WHERE file_path = $1", DOC_COLUMNS);
    let document = sqlx::query_as::<_, Document>(&sql)
        .bind(path)
        .fetch_optional(pool)
        .await?;

    Ok(document)
}

pub async fn find_documents_by_hash(
    hash: &str,
    pool: &PgPool,
) -> Result<Vec<Document>, sqlx::Error> {
    let sql = format!("SELECT {} FROM documents WHERE file_hash = $1", DOC_COLUMNS);
    let documents = sqlx::query_as::<_, Document>(&sql)
        .bind(hash)
        .fetch_all(pool)
        .await?;

    Ok(documents)
}

/// Upsert a document into `processing` state before extraction/embedding starts.
pub async fn mark_document_processing(
    pool: &PgPool,
    file_name: &str,
    file_path: &str,
    file_type: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let new_id = Uuid::new_v4();
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO documents (id, file_name, file_path, file_type, status, last_error, updated_at)
         VALUES ($1, $2, $3, $4, 'processing', NULL, NOW())
         ON CONFLICT (file_path) DO UPDATE
         SET file_name = EXCLUDED.file_name,
             file_type = EXCLUDED.file_type,
             status = 'processing',
             last_error = NULL,
             file_hash = NULL,
             parser_version = NULL,
             updated_at = NOW()
         RETURNING id",
    )
    .bind(new_id)
    .bind(file_name)
    .bind(file_path)
    .bind(file_type)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Record a failed ingestion attempt so the Library table displays the error and offers Retry.
///
/// Any previously indexed chunks for the document are removed in the same transaction so
/// stale content is never served by retrieval while a document is in `failed` state.
pub async fn mark_document_failed(
    pool: &PgPool,
    file_name: &str,
    file_path: &str,
    file_type: Option<&str>,
    error_message: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let new_id = Uuid::new_v4();
    let doc_id: Uuid = sqlx::query_scalar(
        "INSERT INTO documents (id, file_name, file_path, file_type, status, last_error, updated_at)
         VALUES ($1, $2, $3, $4, 'failed', $5, NOW())
         ON CONFLICT (file_path) DO UPDATE
         SET file_name = EXCLUDED.file_name,
             file_type = EXCLUDED.file_type,
             status = 'failed',
             last_error = EXCLUDED.last_error,
             file_hash = NULL,
             parser_version = NULL,
             updated_at = NOW()
         RETURNING id",
    )
    .bind(new_id)
    .bind(file_name)
    .bind(file_path)
    .bind(file_type)
    .bind(error_message)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM chunks WHERE document_id = $1")
        .bind(doc_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn update_document_location(
    pool: &PgPool,
    id: &Uuid,
    new_file_name: &str,
    new_file_path: &str,
    new_file_type: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE documents
         SET file_name = $1,
             file_path = $2,
             file_type = $3,
             status = 'indexed',
             last_error = NULL,
             updated_at = NOW()
         WHERE id = $4",
    )
    .bind(new_file_name)
    .bind(new_file_path)
    .bind(new_file_type)
    .bind(id)
    .execute(pool)
    .await?;

    Ok(())
}

/// Delete a document, cascade-delete its chunks & vectors, AND prune any orphaned
/// entries from `embedding_cache` that belong to the same embedding model/dimension
/// and are no longer referenced by any remaining chunk.
pub async fn delete_document_deep_by_id(
    id: &Uuid,
    model_name: &str,
    dimension: i32,
    pool: &PgPool,
) -> Result<(u64, u64), sqlx::Error> {
    let mut tx = pool.begin().await?;

    // Collect chunk content hashes before deleting the document.
    let hashes: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT content_hash
         FROM chunks
         WHERE document_id = $1 AND content_hash IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;

    // ON DELETE CASCADE removes all associated rows from `chunks` (including embeddings).
    let deleted_docs = sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

    let mut pruned_cache = 0u64;
    if !hashes.is_empty() {
        pruned_cache = sqlx::query(
            "DELETE FROM embedding_cache ec
             WHERE ec.content_hash = ANY($1)
               AND ec.model_name = $2
               AND ec.dimension = $3
               AND NOT EXISTS (
                   SELECT 1 FROM chunks c WHERE c.content_hash = ec.content_hash
               )",
        )
        .bind(&hashes)
        .bind(model_name)
        .bind(dimension)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }

    tx.commit().await?;
    Ok((deleted_docs, pruned_cache))
}

pub async fn delete_document_by_id(
    id: &Uuid,
    model_name: &str,
    dimension: i32,
    pool: &PgPool,
) -> Result<u64, sqlx::Error> {
    let (deleted, _) = delete_document_deep_by_id(id, model_name, dimension, pool).await?;
    Ok(deleted)
}

pub async fn delete_document_by_path(
    path: &str,
    model_name: &str,
    dimension: i32,
    pool: &PgPool,
) -> Result<u64, sqlx::Error> {
    let id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM documents WHERE file_path = $1")
        .bind(path)
        .fetch_optional(pool)
        .await?;
    match id {
        Some(doc_id) => delete_document_by_id(&doc_id, model_name, dimension, pool).await,
        None => Ok(0),
    }
}

/// Delete all documents stored inside a directory prefix (used for subfolder deletion/rename).
pub async fn delete_documents_by_path_prefix(
    prefix: &str,
    model_name: &str,
    dimension: i32,
    pool: &PgPool,
) -> Result<u64, sqlx::Error> {
    let trimmed = prefix.trim_end_matches('/');
    let pattern = format!("{}/%", escape_like(trimmed));
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM documents WHERE file_path LIKE $1 ESCAPE '\\'")
            .bind(pattern)
            .fetch_all(pool)
            .await?;

    let mut total = 0u64;
    for id in ids {
        total += delete_document_by_id(&id, model_name, dimension, pool).await?;
    }
    Ok(total)
}

/// Clear all indexed documents, chunks, and cached embeddings (files on disk remain untouched).
pub async fn clear_index(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let deleted = sqlx::query("DELETE FROM documents")
        .execute(&mut *tx)
        .await?
        .rows_affected();
    sqlx::query("DELETE FROM embedding_cache")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(deleted)
}

pub async fn get_all_documents(pool: &PgPool) -> Result<Vec<Document>, sqlx::Error> {
    let sql = format!("SELECT {} FROM documents ORDER BY updated_at DESC", DOC_COLUMNS);
    let documents: Vec<Document> = sqlx::query_as::<_, Document>(&sql)
        .fetch_all(pool)
        .await?;

    Ok(documents)
}

pub async fn list_document_summaries(
    pool: &PgPool,
    query: Option<&str>,
    status: Option<&str>,
    file_type: Option<&str>,
) -> Result<Vec<DocumentSummary>, sqlx::Error> {
    let search_pattern = query
        .map(|q| q.trim())
        .filter(|q| !q.is_empty())
        .map(|q| format!("%{}%", escape_like(&q.to_lowercase())));

    sqlx::query_as::<_, DocumentSummary>(
        "SELECT
            d.id,
            d.file_name,
            d.file_path,
            d.file_type,
            d.status,
            d.last_error,
            d.page_count,
            COUNT(c.id) AS chunk_count,
            d.created_at,
            d.updated_at
         FROM documents d
         LEFT JOIN chunks c ON c.document_id = d.id
         WHERE ($1::text IS NULL OR LOWER(d.file_name) LIKE $1 ESCAPE '\\')
           AND ($2::text IS NULL OR d.status = $2)
           AND ($3::text IS NULL OR d.file_type = $3)
         GROUP BY d.id
         ORDER BY d.updated_at DESC, d.file_name ASC",
    )
    .bind(search_pattern)
    .bind(status.filter(|s| !s.trim().is_empty()))
    .bind(file_type.filter(|t| !t.trim().is_empty()))
    .fetch_all(pool)
    .await
}

pub async fn count_by_status(pool: &PgPool) -> Result<(i64, i64, i64), sqlx::Error> {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT
            COUNT(*) FILTER (WHERE status = 'indexed'),
            COUNT(*) FILTER (WHERE status = 'processing'),
            COUNT(*) FILTER (WHERE status = 'failed')
         FROM documents",
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn get_document_by_path_tx(
    tx: &mut Transaction<'_, Postgres>,
    path: &str,
) -> Result<Option<Document>, sqlx::Error> {
    let sql = format!("SELECT {} FROM documents WHERE file_path = $1", DOC_COLUMNS);
    let document = sqlx::query_as::<_, Document>(&sql)
        .bind(path)
        .fetch_optional(&mut **tx)
        .await?;

    Ok(document)
}

pub async fn insert_document_tx(
    tx: &mut Transaction<'_, Postgres>,
    document: &Document,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO documents
         (id, file_name, file_path, file_hash, file_type, parser_version, status, last_error, page_count)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.parser_version)
    .bind(&document.status)
    .bind(&document.last_error)
    .bind(document.page_count)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

pub async fn update_document_tx(
    tx: &mut Transaction<'_, Postgres>,
    document: &Document,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE documents
         SET file_name = $1,
             file_hash = $2,
             file_type = $3,
             parser_version = $4,
             status = $5,
             last_error = $6,
             page_count = $7,
             updated_at = $8
         WHERE id = $9",
    )
    .bind(&document.file_name)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.parser_version)
    .bind(&document.status)
    .bind(&document.last_error)
    .bind(document.page_count)
    .bind(document.updated_at)
    .bind(document.id)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
