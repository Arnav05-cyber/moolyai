use uuid::Uuid;

pub struct Chunk {
  pub id: Uuid,
  pub document_id: Uuid,
  pub chunk_index: i32,
  pub content: String,
  pub embedding: Vec<f32>
}