use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Chunk {
  pub id: Uuid,
  pub document_id: Uuid,
  pub chunk_index: i32,
  pub content: String,
  pub embedding: pgvector::Vector
}