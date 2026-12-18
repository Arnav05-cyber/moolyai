use sqlx::PgPool;
use uuid::Uuid;

use crate::models::document::Document;

pub async fn insert_document(pool: &PgPool, document: &Document) -> Result<(), sqlx::Error> {
  sqlx::query(
        "INSERT INTO documents (id, file_name, file_path, file_hash)
         VALUES ($1, $2, $3, $4)"
    )

    .bind(document.id)
    .bind(&document.file_name)
    .bind(&document.file_path)
    .bind(&document.file_hash)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn get_doucument_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Document>, sqlx::Error>{
  let document = sqlx::query_as::<_, Document>(
    "SELECT * FROM documents WHERE id = $1"
  )
  .bind(id)
  .fetch_optional(pool)
  .await?;

  Ok(document)
}

pub async fn get_docuemnt_by_path(path: &str, pool: &PgPool) -> Result<Option<Document>, sqlx::Error> {
  let document = sqlx::query_as::<_,Document> (
    "SELECT * from documents WHERE file_path = $1"
  )
  .bind(path)
  .fetch_optional(pool)
  .await?;

  Ok(document)
}

pub async fn delete_document_by_id(id: &Uuid, pool: &PgPool) -> Result<(), sqlx::Error> {
  let result = sqlx::query(
    "DELETE FROM documents WHERE id = $1"
  )
  .bind(id)
  .execute(pool)
  .await?;

  println!("Deleted rows: {}", result.rows_affected());
}

pub async fn get_all_documents(pool: &PgPool) -> Result<Vec<Document>, sqlx::Error> {
  let documents: Vec<Document> = sqlx::query_as::<_,Document> (
    "SELECT * FROM documents"
  )
  .fetch_all(pool)
  .await?;

  Ok(documents)
}


