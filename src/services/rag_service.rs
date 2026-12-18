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

    let results = chunk_repository::search_similar_chunks(
        pool,
        query_embedding,
        limit,
    ).await?;

    println!("\n========== RETRIEVAL RESULTS ==========");

    let mut chunks = Vec::new();

    for (chunk, distance) in results {

        let similarity = 1.0 - distance;

        println!(
            "\nChunk index: {}",
            chunk.chunk_index
        );

        println!(
            "Document ID: {}",
            chunk.document_id
        );

        println!(
            "Cosine distance: {:.4}",
            distance
        );

        println!(
            "Cosine similarity: {:.4}",
            similarity
        );

        println!("Content:\n{}", chunk.content);

        chunks.push(chunk);
    }

    println!("\n=======================================\n");

    Ok(chunks)
}