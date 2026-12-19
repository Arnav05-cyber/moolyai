use anyhow::Result;
use sqlx::PgPool;

use crate::models::chunk::Chunk;
use crate::processing::embedder::Embedder;
use crate::repository::chunk_repository;

pub async fn retrieve_relevant_chunks(
    pool: &PgPool,
    embedding_model: &Embedder,
    query: &str,
    limit: i64,
) -> Result<Vec<Chunk>> {
    let embedding = embedding_model.embed_text(query).await?;

    let query_embedding: Vec<f32> = embedding.vec.into_iter().map(|value| value as f32).collect();

    let results = chunk_repository::search_similar_chunks(pool, query_embedding, limit).await?;

    println!("\n========== RETRIEVAL RESULTS ==========");

    let mut chunks = Vec::new();

    for (chunk, distance) in results {
        let similarity = 1.0 - distance;

        println!(
            "\nChunk {} | Doc ID: {} | Distance: {:.4} | Similarity: {:.4}",
            chunk.chunk_index, chunk.document_id, distance, similarity
        );

        if chunk.section_label.is_some() || chunk.heading.is_some() {
            println!(
                "Section: {} | Heading: {}",
                chunk.section_label.as_deref().unwrap_or("-"),
                chunk.heading.as_deref().unwrap_or("-")
            );
        }

        println!("Content:\n{}", chunk.content);

        chunks.push(chunk);
    }

    println!("\n=======================================\n");

    Ok(chunks)
}
