use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use moka::future::Cache;
use sha2::{Digest, Sha256};

use crate::repository::chunk_repository::RetrievedChunk;

/// A cached, side-effect-free assistant answer (used only when no workspace
/// mutations or touched paths occurred).
#[derive(Debug, Clone)]
pub struct CachedChatResponse {
    pub answer: String,
    pub used_rag: bool,
    pub effective_query: Option<String>,
    pub sources: Vec<RetrievedChunk>,
    #[allow(dead_code)]
    pub source_numbers: Vec<usize>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct CacheStatsSnapshot {
    pub query_entries: u64,
    pub retrieval_entries: u64,
    pub response_entries: u64,
    pub response_hits: u64,
    pub response_misses: u64,
    pub response_hit_rate: f64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub saved_input_tokens: u64,
    pub saved_output_tokens: u64,
    pub corpus_version: u64,
}

/// In-process async caches for query embeddings, retrieval results, and final
/// assistant responses.
///
/// Retrieval + response cache keys incorporate `corpus_version`, which is bumped
/// atomically on every document ingestion, move, or deletion so stale results
/// are never served.
pub struct RagCache {
    query_embeddings: Cache<(String, String), Vec<f32>>,
    retrievals: Cache<String, Vec<RetrievedChunk>>,
    responses: Cache<String, CachedChatResponse>,
    corpus_version: AtomicU64,
    response_hits: AtomicU64,
    response_misses: AtomicU64,
    total_input_tokens: AtomicU64,
    total_output_tokens: AtomicU64,
    saved_input_tokens: AtomicU64,
    saved_output_tokens: AtomicU64,
}

impl RagCache {
    pub fn new(
        query_capacity: u64,
        query_ttl: Duration,
        retrieval_capacity: u64,
        retrieval_ttl: Duration,
        response_capacity: u64,
        response_ttl: Duration,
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
            responses: Cache::builder()
                .max_capacity(response_capacity.max(1))
                .time_to_live(response_ttl)
                .build(),
            corpus_version: AtomicU64::new(0),
            response_hits: AtomicU64::new(0),
            response_misses: AtomicU64::new(0),
            total_input_tokens: AtomicU64::new(0),
            total_output_tokens: AtomicU64::new(0),
            saved_input_tokens: AtomicU64::new(0),
            saved_output_tokens: AtomicU64::new(0),
        }
    }

    pub fn corpus_version(&self) -> u64 {
        self.corpus_version.load(Ordering::Acquire)
    }

    pub fn invalidate_retrieval(&self) {
        self.corpus_version.fetch_add(1, Ordering::Release);
    }

    fn query_cache_key(model: &str, dim: usize, query: &str) -> (String, String) {
        (
            format!("{}#{}", model, dim),
            normalize_cache_key(query),
        )
    }

    pub async fn get_query_embedding(
        &self,
        model: &str,
        dim: usize,
        query: &str,
    ) -> Option<Vec<f32>> {
        let key = Self::query_cache_key(model, dim, query);
        self.query_embeddings.get(&key).await
    }

    pub async fn insert_query_embedding(
        &self,
        model: &str,
        dim: usize,
        query: &str,
        vector: Vec<f32>,
    ) {
        let key = Self::query_cache_key(model, dim, query);
        self.query_embeddings.insert(key, vector).await;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn retrieval_key(
        &self,
        model: &str,
        dim: usize,
        query: &str,
        top_k: i64,
        file_type: Option<&str>,
        path_prefix: Option<&str>,
        tuning_signature: &str,
    ) -> String {
        let version = self.corpus_version();
        let raw = format!(
            "v={}|m={}|d={}|k={}|t={}|p={}|x={}|q={}",
            version,
            model,
            dim,
            top_k,
            file_type.unwrap_or(""),
            path_prefix.unwrap_or(""),
            tuning_signature,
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

    #[allow(clippy::too_many_arguments)]
    pub fn response_key(
        &self,
        mode: &str,
        model: &str,
        question: &str,
        history_digest: &str,
        top_k: i64,
        file_type: Option<&str>,
        path_prefix: Option<&str>,
        prompt_version: &str,
    ) -> String {
        let raw = format!(
            "v={}|mode={}|model={}|prompt={}|k={}|t={}|p={}|h={}|q={}",
            self.corpus_version(),
            mode,
            model,
            prompt_version,
            top_k,
            file_type.unwrap_or(""),
            path_prefix.unwrap_or(""),
            history_digest,
            normalize_cache_key(question),
        );
        sha256_hex(&raw)
    }

    pub async fn get_response(&self, key: &str) -> Option<CachedChatResponse> {
        let hit = self.responses.get(key).await;
        if let Some(cached) = &hit {
            self.response_hits.fetch_add(1, Ordering::Relaxed);
            self.saved_input_tokens
                .fetch_add(cached.input_tokens, Ordering::Relaxed);
            self.saved_output_tokens
                .fetch_add(cached.output_tokens, Ordering::Relaxed);
        } else {
            self.response_misses.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    pub async fn insert_response(&self, key: String, response: CachedChatResponse) {
        self.responses.insert(key, response).await;
    }

    pub fn record_usage(&self, input_tokens: u64, output_tokens: u64) {
        self.total_input_tokens
            .fetch_add(input_tokens, Ordering::Relaxed);
        self.total_output_tokens
            .fetch_add(output_tokens, Ordering::Relaxed);
    }

    pub async fn stats(&self) -> CacheStatsSnapshot {
        let hits = self.response_hits.load(Ordering::Relaxed);
        let misses = self.response_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        CacheStatsSnapshot {
            query_entries: self.query_embeddings.entry_count(),
            retrieval_entries: self.retrievals.entry_count(),
            response_entries: self.responses.entry_count(),
            response_hits: hits,
            response_misses: misses,
            response_hit_rate: if total == 0 {
                0.0
            } else {
                hits as f64 / total as f64
            },
            total_input_tokens: self.total_input_tokens.load(Ordering::Relaxed),
            total_output_tokens: self.total_output_tokens.load(Ordering::Relaxed),
            saved_input_tokens: self.saved_input_tokens.load(Ordering::Relaxed),
            saved_output_tokens: self.saved_output_tokens.load(Ordering::Relaxed),
            corpus_version: self.corpus_version(),
        }
    }

    #[allow(dead_code)]
    pub async fn clear_response_cache(&self) {
        self.responses.invalidate_all();
    }

    pub async fn clear_all(&self) {
        self.query_embeddings.invalidate_all();
        self.retrievals.invalidate_all();
        self.responses.invalidate_all();
        self.corpus_version.fetch_add(1, Ordering::Release);
        self.response_hits.store(0, Ordering::Relaxed);
        self.response_misses.store(0, Ordering::Relaxed);
        self.total_input_tokens.store(0, Ordering::Relaxed);
        self.total_output_tokens.store(0, Ordering::Relaxed);
        self.saved_input_tokens.store(0, Ordering::Relaxed);
        self.saved_output_tokens.store(0, Ordering::Relaxed);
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

    fn new_cache() -> RagCache {
        RagCache::new(
            16,
            Duration::from_secs(60),
            16,
            Duration::from_secs(60),
            16,
            Duration::from_secs(60),
        )
    }

    #[tokio::test]
    async fn retrieval_cache_key_changes_after_invalidation() {
        let cache = new_cache();
        let k1 = cache.retrieval_key("emb", 1536, "What is   EVA?", 5, None, None, "x");
        let k2 = cache.retrieval_key("emb", 1536, "what is eva?", 5, None, None, "x");
        assert_eq!(k1, k2);

        let k_other_dim = cache.retrieval_key("emb", 3072, "what is eva?", 5, None, None, "x");
        assert_ne!(k2, k_other_dim);

        let k_other_tuning = cache.retrieval_key("emb", 1536, "what is eva?", 5, None, None, "y");
        assert_ne!(k2, k_other_tuning);

        cache.invalidate_retrieval();
        let k3 = cache.retrieval_key("emb", 1536, "what is eva?", 5, None, None, "x");
        assert_ne!(k1, k3);

        cache
            .insert_query_embedding("emb", 1536, "EVA", vec![1.0, 2.0])
            .await;
        assert_eq!(
            cache.get_query_embedding("emb", 1536, "  eva  ").await,
            Some(vec![1.0, 2.0])
        );
        assert_eq!(cache.get_query_embedding("emb", 3072, "eva").await, None);
    }

    #[tokio::test]
    async fn response_cache_tracks_hits_tokens_and_invalidates() {
        let cache = new_cache();
        let key = cache.response_key(
            "rag",
            "gemini",
            "What is EVA?",
            "no-history",
            5,
            None,
            None,
            "v2",
        );
        assert!(cache.get_response(&key).await.is_none());

        cache.record_usage(120, 30);
        cache
            .insert_response(
                key.clone(),
                CachedChatResponse {
                    answer: "Economic Value Added".to_string(),
                    used_rag: true,
                    effective_query: Some("What is EVA?".to_string()),
                    sources: Vec::new(),
                    source_numbers: Vec::new(),
                    input_tokens: 120,
                    output_tokens: 30,
                },
            )
            .await;

        let hit = cache.get_response(&key).await.expect("cache hit");
        assert_eq!(hit.answer, "Economic Value Added");
        let stats = cache.stats().await;
        assert_eq!(stats.response_hits, 1);
        assert_eq!(stats.response_misses, 1);
        assert_eq!(stats.total_input_tokens, 120);
        assert_eq!(stats.saved_output_tokens, 30);

        cache.clear_all().await;
        assert_eq!(cache.stats().await.total_input_tokens, 0);
    }
}
