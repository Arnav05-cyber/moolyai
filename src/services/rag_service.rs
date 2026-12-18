use sqlx::PgPool;
use anyhow::Result;

use crate::pdf::Embedder;
use crate::models::chunk::Chunk;
use crate::repository::chunk_repository;

pub async fn retrieve_relevant_chunks(
    pool: &PgPool,
    embedding_model: &Embedder,
    query: &str,
    limit: i64,
) -> Result<Vec<Chunk>> {


  let embedding = embedding_model.embed_text(query).await?;

  let query_embedding: Vec<f32> = embedding
        .vec
        .into_iter()
        .map(|value| value as f32)
        .collect();


  let chunks = chunk_repository::search_similar_chunks(
        pool,
        query_embedding,
        limit,
    ).await?;

    Ok(chunks)

}