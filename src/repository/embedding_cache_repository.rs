use std::collections::HashMap;

use sqlx::PgPool;

#[derive(sqlx::FromRow)]
struct CachedEmbeddingRow {
    content_hash: String,
    embedding: pgvector::Vector,
}

/// Look up cached chunk embeddings in PostgreSQL for the given model and content hashes.
pub async fn get_cached_embeddings(
    pool: &PgPool,
    model_name: &str,
    hashes: &[String],
) -> Result<HashMap<String, Vec<f32>>, sqlx::Error> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query_as::<_, CachedEmbeddingRow>(
        "SELECT content_hash, embedding
         FROM embedding_cache
         WHERE model_name = $1 AND content_hash = ANY($2)",
    )
    .bind(model_name)
    .bind(hashes)
    .fetch_all(pool)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        map.insert(row.content_hash, row.embedding.to_vec());
    }
    Ok(map)
}

/// Store newly computed chunk embeddings in PostgreSQL so future re-indexes reuse them.
pub async fn upsert_cached_embeddings(
    pool: &PgPool,
    model_name: &str,
    entries: &[(String, Vec<f32>)],
) -> Result<(), sqlx::Error> {
    if entries.is_empty() {
        return Ok(());
    }

    // Batch inside one transaction for low round-trip overhead.
    let mut tx = pool.begin().await?;
    for (hash, vector) in entries {
        let vec = pgvector::Vector::from(vector.clone());
        sqlx::query(
            "INSERT INTO embedding_cache (content_hash, model_name, embedding)
             VALUES ($1, $2, $3)
             ON CONFLICT (content_hash, model_name) DO NOTHING",
        )
        .bind(hash)
        .bind(model_name)
        .bind(vec)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    Ok(())
}
