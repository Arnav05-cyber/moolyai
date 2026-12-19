use uuid::Uuid;

use crate::models::chunk::Chunk;

use sqlx::{PgPool, Postgres, Transaction};

#[derive(Debug, sqlx::FromRow)]
struct ChunkSearchResult {
    id: Uuid,
    document_id: Uuid,
    chunk_index: i32,
    content: String,
    section_label: Option<String>,
    heading: Option<String>,
    embedding: pgvector::Vector,
    distance: f64,
}

// Insert a new chunk
pub async fn insert_chunk(pool: &PgPool, chunk: &Chunk) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chunks
         (id, document_id, chunk_index, content, section_label, heading, embedding)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(chunk.id)
    .bind(chunk.document_id)
    .bind(chunk.chunk_index)
    .bind(&chunk.content)
    .bind(&chunk.section_label)
    .bind(&chunk.heading)
    .bind(&chunk.embedding)
    .execute(pool)
    .await?;

    Ok(())
}

// Get a chunk using its ID
pub async fn get_chunk_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Chunk>, sqlx::Error> {
    let chunk = sqlx::query_as::<_, Chunk>("SELECT * FROM chunks WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;

    Ok(chunk)
}

// Get all chunks belonging to a document
pub async fn get_chunks_by_document_id(
    id: &Uuid,
    pool: &PgPool,
) -> Result<Vec<Chunk>, sqlx::Error> {
    let chunks = sqlx::query_as::<_, Chunk>(
        "SELECT * FROM chunks
         WHERE document_id = $1
         ORDER BY chunk_index ASC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;

    Ok(chunks)
}

// Delete all chunks belonging to a document
pub async fn delete_chunks_by_document_id(id: &Uuid, pool: &PgPool) -> Result<(), sqlx::Error> {
    let result = sqlx::query("DELETE FROM chunks WHERE document_id = $1")
        .bind(id)
        .execute(pool)
        .await?;

    println!("Deleted chunks: {}", result.rows_affected());

    Ok(())
}

// Retrieve the most similar chunks using cosine distance
pub async fn search_similar_chunks(
    pool: &PgPool,
    query_embedding: Vec<f32>,
    limit: i64,
) -> Result<Vec<(Chunk, f64)>, sqlx::Error> {
    let query_vector = pgvector::Vector::from(query_embedding);

    let results = sqlx::query_as::<_, ChunkSearchResult>(
        "SELECT
            id,
            document_id,
            chunk_index,
            content,
            section_label,
            heading,
            embedding,
            embedding <=> $1 AS distance
         FROM chunks
         WHERE embedding <=> $1 < 0.45
         ORDER BY embedding <=> $1
         LIMIT $2",
    )
    .bind(query_vector)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let results = results
        .into_iter()
        .map(|result| {
            let chunk = Chunk {
                id: result.id,
                document_id: result.document_id,
                chunk_index: result.chunk_index,
                content: result.content,
                section_label: result.section_label,
                heading: result.heading,
                embedding: result.embedding,
            };

            (chunk, result.distance)
        })
        .collect();

    Ok(results)
}

pub async fn delete_chunks_by_document_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    document_id: &Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM chunks WHERE document_id = $1")
        .bind(document_id)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

pub async fn insert_chunk_tx(
    tx: &mut Transaction<'_, Postgres>,
    chunk: &Chunk,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chunks
         (id, document_id, chunk_index, content, section_label, heading, embedding)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(chunk.id)
    .bind(chunk.document_id)
    .bind(chunk.chunk_index)
    .bind(&chunk.content)
    .bind(&chunk.section_label)
    .bind(&chunk.heading)
    .bind(&chunk.embedding)
    .execute(&mut **tx)
    .await?;

    Ok(())
}
