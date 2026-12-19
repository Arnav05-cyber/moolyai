use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use moka::future::Cache;
use sha2::{Digest, Sha256};

use crate::repository::chunk_repository::RetrievedChunk;

/// In-process async caches for query embeddings and retrieval results.
///
/// Retrieval cache keys incorporate `corpus_version`, which is bumped atomically
/// on every document ingestion, move, or deletion so stale results are never served.
pub struct RagCache {
    query_embeddings: Cache<(String, String), Vec<f32>>,
    retrievals: Cache<String, Vec<RetrievedChunk>>,
    corpus_version: AtomicU64,
}

impl RagCache {
    pub fn new(
        query_capacity: u64,
        query_ttl: Duration,
        retrieval_capacity: u64,
        retrieval_ttl: Duration,
    ) -> Self {
        Self {
            query_embeddings: Cache::builder()
                .max_capacity(query_capacity)
                .time_to_live(query_ttl)
                .build(),
            retrievals: Cache::builder()
                .max_capacity(retrieval_capacity)
                .time_to_live(retrieval_ttl)
                .build(),
            corpus_version: AtomicU64::new(0),
        }
    }

    pub fn corpus_version(&self) -> u64 {
        self.corpus_version.load(Ordering::Acquire)
    }

    pub fn invalidate_retrieval(&self) {
        self.corpus_version.fetch_add(1, Ordering::Release);
    }

    pub async fn get_query_embedding(&self, model: &str, query: &str) -> Option<Vec<f32>> {
        let key = (model.to_string(), normalize_cache_key(query));
        self.query_embeddings.get(&key).await
    }

    pub async fn insert_query_embedding(&self, model: &str, query: &str, vector: Vec<f32>) {
        let key = (model.to_string(), normalize_cache_key(query));
        self.query_embeddings.insert(key, vector).await;
    }

    pub fn retrieval_key(
        &self,
        model: &str,
        query: &str,
        top_k: i64,
        file_type: Option<&str>,
        path_prefix: Option<&str>,
    ) -> String {
        let version = self.corpus_version();
        let raw = format!(
            "v={}|m={}|k={}|t={}|p={}|q={}",
            version,
            model,
            top_k,
            file_type.unwrap_or(""),
            path_prefix.unwrap_or(""),
            normalize_cache_key(query),
        );
        sha256_hex(&raw)
    }

    pub async fn get_retrieval(&self, key: &str) -> Option<Vec<RetrievedChunk>> {
        self.retrievals.get(key).await
    }

    pub async fn insert_retrieval(&self, key: String, chunks: Vec<RetrievedChunk>) {
        self.retrievals.insert(key, chunks).await;
    }
}

pub fn normalize_cache_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retrieval_cache_key_changes_after_invalidation() {
        let cache = RagCache::new(16, Duration::from_secs(60), 16, Duration::from_secs(60));
        let k1 = cache.retrieval_key("emb", "What is   EVA?", 5, None, None);
        let k2 = cache.retrieval_key("emb", "what is eva?", 5, None, None);
        assert_eq!(k1, k2);

        cache.invalidate_retrieval();
        let k3 = cache.retrieval_key("emb", "what is eva?", 5, None, None);
        assert_ne!(k1, k3);

        cache.insert_query_embedding("emb", "EVA", vec![1.0, 2.0]).await;
        assert_eq!(
            cache.get_query_embedding("emb", "  eva  ").await,
            Some(vec![1.0, 2.0])
        );
    }
}
