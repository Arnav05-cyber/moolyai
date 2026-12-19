use uuid::Uuid;

use crate::models::document::Document;
use sqlx::{PgPool, Postgres, Transaction};

pub async fn insert_document(pool: &PgPool, document: &Document) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO documents (id, file_name, file_path, file_hash, file_type)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn get_document_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>("SELECT * FROM documents WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;

    Ok(document)
}

pub async fn get_document_by_path(
    path: &str,
    pool: &PgPool,
) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>("SELECT * FROM documents WHERE file_path = $1")
        .bind(path)
        .fetch_optional(pool)
        .await?;

    Ok(document)
}

pub async fn delete_document_by_id(id: &Uuid, pool: &PgPool) -> Result<(), sqlx::Error> {
    let result = sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;

    println!("Deleted rows: {}", result.rows_affected());

    Ok(())
}

pub async fn delete_document_by_path(path: &str, pool: &PgPool) -> Result<(), sqlx::Error> {
    let result = sqlx::query("DELETE FROM documents WHERE file_path = $1")
        .bind(path)
        .execute(pool)
        .await?;

    println!("Deleted rows: {}", result.rows_affected());

    Ok(())
}

pub async fn get_all_documents(pool: &PgPool) -> Result<Vec<Document>, sqlx::Error> {
    let documents: Vec<Document> = sqlx::query_as::<_, Document>("SELECT * FROM documents")
        .fetch_all(pool)
        .await?;

    Ok(documents)
}

pub async fn get_document_by_path_tx(
    tx: &mut Transaction<'_, Postgres>,
    path: &str,
) -> Result<Option<Document>, sqlx::Error> {
    let document = sqlx::query_as::<_, Document>("SELECT * FROM documents WHERE file_path = $1")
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
        "INSERT INTO documents (id, file_name, file_path, file_hash, file_type)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .bind(&document.file_type)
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
             updated_at = $4
         WHERE id = $5",
    )
    .bind(&document.file_name)
    .bind(&document.file_hash)
    .bind(&document.file_type)
    .bind(document.updated_at)
    .bind(document.id)
    .execute(&mut **tx)
    .await?;

    Ok(())
}
