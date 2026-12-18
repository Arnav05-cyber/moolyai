pub async fn insert_chunk(
    pool: &PgPool,
    chunk: &Chunk,
) -> Result<(), sqlx::Error> {

  sqlx::query(
    "INSERT INTO chunks (id, document_id, chunk_index, content, embedding)
    VALUES ($1, $2, $3, $4, $5)"
  )
  .bind(chunk.id)
  .bind(&chunk.document_id)
  .bind(&chunk.chunk_index)
  .bind(&chunk.content)
  .bind(&chunk.embedding)
  .execute(pool)
  .await?;

  Ok(())
}

pub async fn get_chunk_by_id(id: &Uuid, pool: &PgPool) -> Result<Option<Chunk>, sqlx::Error> {
  let chunk: Option<Chunk> = sqlx::query_as::<_,Chunk>(
    "SELECT * FROM chunks WHERE id = $1"
  )
  .bind(id)
  .fetch_optional(pool)
  .await?;

  Ok(chunk)
}

pub async fn get_chunks_by_document_id(id: &Uuid, pool: &PgPool) -> Result<Vec<Chunk>, sqlx::Error>{
  let chunks: Vec<Chunk> = sqlx::query_as::<_,Chunk>(
    "SELECT * FROM chunks WHERE document_id = $1 ORDER BY chunk_index ASC"
  )
  .bind(id)
  .fetch_all(pool)
  .await?;

  Ok(chunks)
}

pub async fn delete_chunks_by_document_id(id: &Uuid, pool: &PgPool) -> Result<(), sqlx::Error>{
  let result = sqlx::query(
    "DELETE FROM chunks where document_id = $1"
  )
  .bind(id)
  .execute(pool)
  .await?;

  println!("Deleted rows: {}", result.rows_affected());

  Ok(())
}

pub async fn search_similar_chunks(pool: &PgPool, query_embedding: Vec<f32>,
    limit: i64,
) -> Result<Vec<Chunk>, sqlx::Error> {

  let query_vector = pgvector::Vector::from(query_embedding);

  let chunks: Vec<Chunk> = sqlx::query_as::<_, Chunk>(
    "SELECT *
    FROM chunks
    ORDER BY embedding <=> $1
    LIMIT $2;"
  )
  .bind(query_vector)
  .bind(limit)
  .fetch_all(pool)
  .await?;

  Ok(chunks)
}

