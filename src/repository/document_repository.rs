use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::models::document::Document;

pub async fn insert_document(pool: &PgPool, document: &Document) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO documents (id, file_name, file_path, file_hash, file_type, parser_version)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.parser_version)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn get_document_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>(
        "SELECT id, file_name, file_path, file_hash, file_type, parser_version, created_at, updated_at
         FROM documents WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    Ok(document)
}

pub async fn get_document_by_path(
    path: &str,
    pool: &PgPool,
) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>(
        "SELECT id, file_name, file_path, file_hash, file_type, parser_version, created_at, updated_at
         FROM documents WHERE file_path = $1",
    )
    .bind(path)
    .fetch_optional(pool)
    .await?;

    Ok(document)
}

pub async fn find_documents_by_hash(
    hash: &str,
    pool: &PgPool,
) -> Result<Vec<Document>, sqlx::Error> {
    let documents = sqlx::query_as::<_, Document>(
        "SELECT id, file_name, file_path, file_hash, file_type, parser_version, created_at, updated_at
         FROM documents WHERE file_hash = $1",
    )
    .bind(hash)
    .fetch_all(pool)
    .await?;

    Ok(documents)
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

pub async fn delete_document_by_id(id: &Uuid, pool: &PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;

    Ok(result.rows_affected())
}

pub async fn delete_document_by_path(path: &str, pool: &PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM documents WHERE file_path = $1")
        .bind(path)
        .execute(pool)
        .await?;

    Ok(result.rows_affected())
}

/// Delete all documents stored inside a directory prefix (used for subfolder deletion/rename).
pub async fn delete_documents_by_path_prefix(
    prefix: &str,
    pool: &PgPool,
) -> Result<u64, sqlx::Error> {
    let trimmed = prefix.trim_end_matches('/');
    let pattern = format!("{}/%", escape_like(trimmed));
    let result = sqlx::query("DELETE FROM documents WHERE file_path LIKE $1 ESCAPE '\\'")
        .bind(pattern)
        .execute(pool)
        .await?;

    Ok(result.rows_affected())
}

pub async fn get_all_documents(pool: &PgPool) -> Result<Vec<Document>, sqlx::Error> {
    let documents: Vec<Document> = sqlx::query_as::<_, Document>(
        "SELECT id, file_name, file_path, file_hash, file_type, parser_version, created_at, updated_at
         FROM documents",
    )
    .fetch_all(pool)
    .await?;

    Ok(documents)
}

pub async fn get_document_by_path_tx(
    tx: &mut Transaction<'_, Postgres>,
    path: &str,
) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>(
        "SELECT id, file_name, file_path, file_hash, file_type, parser_version, created_at, updated_at
         FROM documents WHERE file_path = $1",
    )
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
        "INSERT INTO documents (id, file_name, file_path, file_hash, file_type, parser_version)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.parser_version)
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
             updated_at = $5
         WHERE id = $6",
    )
    .bind(&document.file_name)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.parser_version)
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
