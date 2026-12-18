use sqlx::PgPool;

pub async fn initialize_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
  sqlx::query(
    "CREATE EXTENSION IF NOT EXISTS vector"
  )
  .execute(pool)
  .await?;

  sqlx::query(
    "
        CREATE TABLE IF NOT EXISTS documents (
            id UUID PRIMARY KEY,
            file_name TEXT NOT NULL,
            file_path TEXT NOT NULL UNIQUE,
            file_hash TEXT,
            created_at TIMESTAMPTZ DEFAULT NOW(),
            updated_at TIMESTAMPTZ DEFAULT NOW()
        )
        "
  )
  .execute(pool)
  .await?;

  sqlx::query(
        "
        CREATE TABLE IF NOT EXISTS chunks (
            id UUID PRIMARY KEY,
            document_id UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            chunk_index INTEGER NOT NULL,
            content TEXT NOT NULL,
            embedding VECTOR(768)
        )
        "
    )
    .execute(pool)
    .await?;

  println!("Db schema initialized");

  Ok(())
}