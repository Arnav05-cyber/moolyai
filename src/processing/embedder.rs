use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use rig_core::embeddings::EmbeddingsBuilder;
use rig_core::operation;
use rig_core::DynModel;
use sqlx::PgPool;
use tracing::{debug, warn};

use crate::cache::sha256_hex;
use crate::repository::embedding_cache_repository;

pub type Embedder = DynModel<operation::Embedding>;

#[derive(Debug, Clone)]
pub struct EmbedderSettings {
    pub model_name: String,
    pub expected_dim: usize,
    pub batch_size: usize,
    pub max_retries: usize,
}

/// Embed a single query with exponential backoff retry and dimension validation.
pub async fn embed_query(
    embedding_model: &Embedder,
    settings: &EmbedderSettings,
    query: &str,
) -> Result<Vec<f32>> {
    let mut attempt = 0usize;
    loop {
        match embedding_model.embed_text(query).await {
            Ok(embedding) => {
                let vec: Vec<f32> = embedding.vec.into_iter().map(|v| v as f32).collect();
                validate_dimension(&vec, settings.expected_dim)?;
                return Ok(vec);
            }
            Err(err) => {
                if attempt >= settings.max_retries || !is_transient_error(&err.to_string()) {
                    return Err(err.into());
                }
                let delay = backoff_delay(attempt);
                warn!(attempt = attempt + 1, delay_ms = delay.as_millis() as u64, error = %err, "Retrying query embedding");
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
        }
    }
}

/// Embed document chunks with PostgreSQL persistent cache reuse and retry/backoff.
///
/// Returns `(content_hash, vector)` in exact input order.
pub async fn embed_texts_cached(
    pool: &PgPool,
    embedding_model: &Embedder,
    settings: &EmbedderSettings,
    texts: &[String],
) -> Result<Vec<(String, Vec<f32>)>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    let hashes: Vec<String> = texts.iter().map(|t| sha256_hex(t)).collect();

    // Deduplicate hashes for DB cache lookup.
    let mut unique_hashes = hashes.clone();
    unique_hashes.sort();
    unique_hashes.dedup();

    let mut cached: HashMap<String, Vec<f32>> = match embedding_cache_repository::get_cached_embeddings(
        pool,
        &settings.model_name,
        settings.expected_dim as i32,
        &unique_hashes,
    )
    .await
    {
        Ok(map) => map,
        Err(e) => {
            warn!(error = %e, "Failed to read embedding_cache; falling back to API");
            HashMap::new()
        }
    };

    // Never trust cached vectors without validating their dimension.
    let before_retain = cached.len();
    cached.retain(|_, vec| vec.len() == settings.expected_dim);
    if cached.len() != before_retain {
        warn!(
            discarded = before_retain - cached.len(),
            expected_dim = settings.expected_dim,
            "Discarded cached embeddings with mismatched dimension"
        );
    }

    // Collect unique cache misses preserving deterministic order.
    let mut misses: Vec<(String, String)> = Vec::new();
    let mut seen_miss = std::collections::HashSet::new();
    for (hash, text) in hashes.iter().zip(texts.iter()) {
        if !cached.contains_key(hash) && seen_miss.insert(hash.clone()) {
            misses.push((hash.clone(), text.clone()));
        }
    }

    let cache_hits = unique_hashes.len().saturating_sub(misses.len());
    debug!(
        total_chunks = texts.len(),
        unique_chunks = unique_hashes.len(),
        cache_hits,
        api_calls_needed = misses.len(),
        "Embedding cache lookup completed"
    );

    if !misses.is_empty() {
        let miss_texts: Vec<String> = misses.iter().map(|(_, text)| text.clone()).collect();
        let new_vectors = embed_texts_raw(embedding_model, settings, &miss_texts).await?;

        let new_entries: Vec<(String, Vec<f32>)> = misses
            .into_iter()
            .zip(new_vectors.into_iter())
            .map(|((hash, _), vec)| (hash, vec))
            .collect();

        if let Err(e) = embedding_cache_repository::upsert_cached_embeddings(
            pool,
            &settings.model_name,
            settings.expected_dim as i32,
            &new_entries,
        )
        .await
        {
            warn!(error = %e, "Failed to persist new embeddings into embedding_cache");
        }

        for (hash, vec) in new_entries {
            cached.insert(hash, vec);
        }
    }

    let mut ordered = Vec::with_capacity(texts.len());
    for hash in hashes {
        let vec = cached
            .get(&hash)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Missing embedding for chunk hash {}", hash))?;
        ordered.push((hash, vec));
    }

    Ok(ordered)
}

/// Embed a slice of text chunks in bounded batches with retry/backoff and dimension checks.
pub async fn embed_texts_raw(
    embedding_model: &Embedder,
    settings: &EmbedderSettings,
    texts: &[String],
) -> Result<Vec<Vec<f32>>> {
    let mut all_vectors = Vec::with_capacity(texts.len());

    for batch in texts.chunks(settings.batch_size.max(1)) {
        let mut attempt = 0usize;
        let batch_vectors = loop {
            let mut builder = EmbeddingsBuilder::new(embedding_model.clone());
            for text in batch {
                builder = builder.document(text.clone())?;
            }

            match builder.build().await {
                Ok(results) => {
                    let mut vectors = Vec::with_capacity(results.len());
                    for (_, chunk_embeddings) in results {
                        let embedding = chunk_embeddings
                            .into_iter()
                            .next()
                            .ok_or_else(|| anyhow::anyhow!("No embedding generated for chunk"))?;
                        let vec: Vec<f32> = embedding.vec.into_iter().map(|v| v as f32).collect();
                        validate_dimension(&vec, settings.expected_dim)?;
                        vectors.push(vec);
                    }
                    break vectors;
                }
                Err(err) => {
                    if attempt >= settings.max_retries || !is_transient_error(&err.to_string()) {
                        return Err(err.into());
                    }
                    let delay = backoff_delay(attempt);
                    warn!(
                        attempt = attempt + 1,
                        batch_len = batch.len(),
                        delay_ms = delay.as_millis() as u64,
                        error = %err,
                        "Retrying chunk embedding batch"
                    );
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
            }
        };

        all_vectors.extend(batch_vectors);
    }

    Ok(all_vectors)
}

fn validate_dimension(vec: &[f32], expected_dim: usize) -> Result<()> {
    if vec.len() != expected_dim {
        anyhow::bail!(
            "Embedding dimension mismatch: got {}, expected {}",
            vec.len(),
            expected_dim
        );
    }
    Ok(())
}

fn is_transient_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("quota")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("500")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("temporarily unavailable")
        || lower.contains("connection reset")
}

fn backoff_delay(attempt: usize) -> Duration {
    let base_ms = 500u64.saturating_mul(1u64 << attempt.min(5));
    // Deterministic tiny jitter from current clock nanos avoids adding rand dep.
    let jitter_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.subsec_nanos() as u64) % 250)
        .unwrap_or(0);
    Duration::from_millis(base_ms + jitter_ms)
}
