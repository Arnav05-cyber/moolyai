use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use moka::future::Cache;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tracing::{info, warn};
use uuid::Uuid;

use crate::repository::chunk_repository::RetrievedChunk;

/// A cached, side-effect-free assistant answer (used only when no workspace
/// mutations or touched paths occurred).
#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedRewrite {
    pub rewritten: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct CacheStatsSnapshot {
    pub cache_backend: &'static str,
    pub persisted_response_entries: u64,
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

#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageSummarySnapshot {
    pub today_input_tokens: u64,
    pub today_output_tokens: u64,
    pub today_requests: u64,
    pub month_cost_usd: f64,
    pub month_requests: u64,
    pub total_requests: u64,
    pub cached_requests: u64,
    pub cached_input_tokens_saved: u64,
    pub cached_output_tokens_saved: u64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct UsageEventRecord {
    pub id: Uuid,
    pub mode: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub estimated_cost_usd: f64,
    pub cached: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct BudgetStatus {
    pub state: &'static str,
    pub blocked: bool,
    pub message: Option<String>,
    pub daily_remaining_tokens: Option<u64>,
    pub monthly_remaining_usd: Option<f64>,
}

/// Error returned by chat when a hard budget limit blocks an LLM call.
#[derive(Debug, Clone)]
pub struct BudgetExceeded {
    pub message: String,
}

impl fmt::Display for BudgetExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for BudgetExceeded {}

#[derive(Debug, sqlx::FromRow)]
struct ResponseCacheRow {
    answer: String,
    used_rag: bool,
    effective_query: Option<String>,
    sources: serde_json::Value,
    source_numbers: serde_json::Value,
    input_tokens: i64,
    output_tokens: i64,
}

#[derive(Debug, sqlx::FromRow)]
struct QueryEmbeddingRow {
    vector: serde_json::Value,
}

#[derive(Debug, sqlx::FromRow)]
struct RetrievalCacheRow {
    chunks: serde_json::Value,
}

#[derive(Debug, sqlx::FromRow)]
struct UsageSummaryRow {
    today_input_tokens: i64,
    today_output_tokens: i64,
    today_requests: i64,
    month_cost_usd: f64,
    month_requests: i64,
    total_requests: i64,
    cached_requests: i64,
    cached_input_tokens_saved: i64,
    cached_output_tokens_saved: i64,
}

/// In-process async caches for query embeddings, retrieval results, and final
/// assistant responses, with an optional PostgreSQL L2 mirror for responses and
/// a persistent token/cost usage ledger.
///
/// Retrieval + response cache keys incorporate `corpus_version`, which is bumped
/// atomically (and persisted) on every document ingestion, move, deletion, or
/// settings change so stale results are never served.
pub struct RagCache {
    query_embeddings: Cache<(String, String), Vec<f32>>,
    retrievals: Cache<String, Vec<RetrievedChunk>>,
    rerank_scores: Cache<String, f64>,
    responses: Cache<String, CachedChatResponse>,
    rewrites: Cache<String, CachedRewrite>,
    /// Per-response-key locks used to coalesce concurrent identical requests
    /// (single-flight) so only one model call is made for the same cache key.
    in_flight: Cache<String, Arc<tokio::sync::Mutex<()>>>,
    query_ttl: Duration,
    retrieval_ttl: Duration,
    response_ttl: Duration,
    pool: OnceLock<PgPool>,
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
            rerank_scores: Cache::builder()
                .max_capacity(retrieval_capacity.saturating_mul(16).max(256))
                .time_to_live(query_ttl)
                .build(),
            responses: Cache::builder()
                .max_capacity(response_capacity.max(1))
                .time_to_live(response_ttl)
                .build(),
            rewrites: Cache::builder()
                .max_capacity(response_capacity.max(16))
                .time_to_live(response_ttl)
                .build(),
            in_flight: Cache::builder()
                .max_capacity(2048)
                .time_to_idle(Duration::from_secs(300))
                .build(),
            query_ttl,
            retrieval_ttl,
            response_ttl,
            pool: OnceLock::new(),
            corpus_version: AtomicU64::new(0),
            response_hits: AtomicU64::new(0),
            response_misses: AtomicU64::new(0),
            total_input_tokens: AtomicU64::new(0),
            total_output_tokens: AtomicU64::new(0),
            saved_input_tokens: AtomicU64::new(0),
            saved_output_tokens: AtomicU64::new(0),
        }
    }

    /// Attach PostgreSQL as the persistent L2 response cache + usage ledger.
    /// Safe to call once; subsequent calls are ignored.
    pub fn attach_pool(&self, pool: PgPool) {
        let _ = self.pool.set(pool);
    }

    pub fn has_persistent_store(&self) -> bool {
        self.pool.get().is_some()
    }

    pub fn cache_backend(&self) -> &'static str {
        if self.has_persistent_store() {
            "postgres"
        } else {
            "memory"
        }
    }

    /// Load the persisted corpus epoch from PostgreSQL. Must be called after
    /// attaching the pool and before serving traffic so keys from previous runs
    /// are invalidated correctly.
    pub async fn init_persistent_state(&self) -> Result<u64, sqlx::Error> {
        let Some(pool) = self.pool.get() else {
            return Ok(self.corpus_version());
        };
        let version: i64 = sqlx::query_scalar(
            "INSERT INTO cache_state (id, corpus_version) VALUES (TRUE, 0)
             ON CONFLICT (id) DO UPDATE SET id = cache_state.id
             RETURNING corpus_version",
        )
        .fetch_one(pool)
        .await?;
        let version = version.max(0) as u64;
        self.corpus_version.store(version, Ordering::Release);
        Ok(version)
    }


    /// Refresh the in-memory corpus epoch from PostgreSQL so another process
    /// that cleared/invalidated the cache is respected without a restart.
    /// Returns true when the local epoch advanced and in-memory caches were reset.
    pub async fn sync_persisted_corpus(&self) -> bool {
        let Some(pool) = self.pool.get() else {
            return false;
        };
        match sqlx::query_scalar::<_, i64>(
            "SELECT corpus_version FROM cache_state WHERE id = TRUE",
        )
        .fetch_optional(pool)
        .await
        {
            Ok(Some(persisted)) => {
                let persisted = persisted.max(0) as u64;
                if persisted > self.corpus_version() {
                    self.corpus_version.store(persisted, Ordering::Release);
                    self.retrievals.invalidate_all();
                    self.rerank_scores.invalidate_all();
                    self.responses.invalidate_all();
                    return true;
                }
            }
            Ok(None) => {}
            Err(e) => warn!(error = %e, "Failed to sync corpus_version from cache_state"),
        }
        false
    }

    async fn persist_corpus_version_now(&self, version: u64) {
        let Some(pool) = self.pool.get() else {
            return;
        };
        let version = version.min(i64::MAX as u64) as i64;
        if let Err(e) = sqlx::query(
            "INSERT INTO cache_state (id, corpus_version, updated_at)
             VALUES (TRUE, GREATEST($1, 0), NOW())
             ON CONFLICT (id) DO UPDATE SET
                corpus_version = GREATEST(cache_state.corpus_version, EXCLUDED.corpus_version),
                updated_at = NOW()",
        )
        .bind(version)
        .execute(pool)
        .await
        {
            warn!(error = %e, "Failed to persist corpus_version to cache_state");
        }
    }

    fn persist_corpus_version(&self, version: u64) {
        let Some(pool) = self.pool.get().cloned() else {
            return;
        };
        let version = version.min(i64::MAX as u64) as i64;
        tokio::spawn(async move {
            let result = sqlx::query(
                "INSERT INTO cache_state (id, corpus_version, updated_at)
                 VALUES (TRUE, GREATEST($1, 0), NOW())
                 ON CONFLICT (id) DO UPDATE SET
                    corpus_version = GREATEST(cache_state.corpus_version, EXCLUDED.corpus_version),
                    updated_at = NOW()",
            )
            .bind(version)
            .execute(&pool)
            .await;
            if let Err(e) = result {
                warn!(error = %e, "Failed to persist corpus_version to cache_state");
            }
        });
    }

    pub fn corpus_version(&self) -> u64 {
        self.corpus_version.load(Ordering::Acquire)
    }

    pub fn invalidate_retrieval(&self) {
        let version = self.corpus_version.fetch_add(1, Ordering::Release) + 1;
        self.rerank_scores.invalidate_all();
        self.persist_corpus_version(version);
    }

    fn query_cache_key(model: &str, dim: usize, query: &str) -> (String, String) {
        (format!("{}#{}", model, dim), normalize_cache_key(query))
    }

    fn query_db_key(model: &str, dim: usize, query: &str) -> String {
        sha256_hex(&format!("q|{}|{}|{}", model, dim, normalize_cache_key(query)))
    }

    fn ttl_expiry(ttl: Duration) -> chrono::DateTime<Utc> {
        Utc::now() + chrono::Duration::seconds(ttl.as_secs().clamp(1, i64::MAX as u64) as i64)
    }

    pub async fn get_query_embedding(
        &self,
        model: &str,
        dim: usize,
        query: &str,
    ) -> Option<Vec<f32>> {
        let key = Self::query_cache_key(model, dim, query);
        if let Some(vec) = self.query_embeddings.get(&key).await {
            return Some(vec);
        }
        // L2: persistent PostgreSQL mirror of query embeddings.
        let pool = self.pool.get()?;
        let db_key = Self::query_db_key(model, dim, query);
        let row = match sqlx::query_as::<_, QueryEmbeddingRow>(
            "SELECT vector FROM query_embedding_cache
             WHERE cache_key = $1 AND expires_at > NOW()",
        )
        .bind(&db_key)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(e) => {
                warn!(error = %e, "Persistent query embedding cache lookup failed; treating as miss");
                return None;
            }
        };
        let vec: Vec<f32> = match serde_json::from_value(row.vector) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to deserialize cached query embedding; discarding entry");
                return None;
            }
        };
        if vec.len() != dim {
            return None;
        }
        self.query_embeddings.insert(key, vec.clone()).await;
        info!(model, dim, "Query embedding cache hit (Postgres L2)");
        Some(vec)
    }

    pub async fn insert_query_embedding(
        &self,
        model: &str,
        dim: usize,
        query: &str,
        vector: Vec<f32>,
    ) {
        let key = Self::query_cache_key(model, dim, query);
        self.query_embeddings.insert(key, vector.clone()).await;

        let Some(pool) = self.pool.get() else {
            return;
        };
        let db_key = Self::query_db_key(model, dim, query);
        let vector_json = match serde_json::to_value(&vector) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to serialize query embedding; skipping persistent insert");
                return;
            }
        };
        let normalized_query = normalize_cache_key(query);
        let expires_at = Self::ttl_expiry(self.query_ttl);
        let result = sqlx::query(
            "INSERT INTO query_embedding_cache
                (cache_key, model, dimension, query, vector, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, NOW(), $6)
             ON CONFLICT (cache_key) DO UPDATE SET
                model = EXCLUDED.model,
                dimension = EXCLUDED.dimension,
                query = EXCLUDED.query,
                vector = EXCLUDED.vector,
                created_at = NOW(),
                expires_at = EXCLUDED.expires_at",
        )
        .bind(&db_key)
        .bind(model)
        .bind(dim.min(i32::MAX as usize) as i32)
        .bind(&normalized_query)
        .bind(vector_json)
        .bind(expires_at)
        .execute(pool)
        .await;
        if let Err(e) = result {
            warn!(error = %e, "Failed to persist query embedding to PostgreSQL cache");
        }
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
        if let Some(chunks) = self.retrievals.get(key).await {
            return Some(chunks);
        }
        // L2: persistent PostgreSQL mirror of retrieval results.
        let pool = self.pool.get()?;
        let row = match sqlx::query_as::<_, RetrievalCacheRow>(
            "SELECT chunks FROM retrieval_cache
             WHERE cache_key = $1 AND expires_at > NOW()",
        )
        .bind(key)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(e) => {
                warn!(error = %e, "Persistent retrieval cache lookup failed; treating as miss");
                return None;
            }
        };
        let chunks: Vec<RetrievedChunk> = match serde_json::from_value(row.chunks) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to deserialize cached retrieval; discarding entry");
                return None;
            }
        };
        self.retrievals.insert(key.to_string(), chunks.clone()).await;
        info!(hits = chunks.len(), "Retrieval cache hit (Postgres L2)");
        Some(chunks)
    }

    pub async fn insert_retrieval(&self, key: String, chunks: Vec<RetrievedChunk>) {
        self.retrievals.insert(key.clone(), chunks.clone()).await;

        let Some(pool) = self.pool.get() else {
            return;
        };
        let chunks_json = match serde_json::to_value(&chunks) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to serialize retrieval chunks; skipping persistent insert");
                return;
            }
        };
        let expires_at = Self::ttl_expiry(self.retrieval_ttl);
        let result = sqlx::query(
            "INSERT INTO retrieval_cache (cache_key, chunks, created_at, expires_at)
             VALUES ($1, $2, NOW(), $3)
             ON CONFLICT (cache_key) DO UPDATE SET
                chunks = EXCLUDED.chunks,
                created_at = NOW(),
                expires_at = EXCLUDED.expires_at",
        )
        .bind(&key)
        .bind(chunks_json)
        .bind(expires_at)
        .execute(pool)
        .await;
        if let Err(e) = result {
            warn!(error = %e, "Failed to persist retrieval result to PostgreSQL cache");
        }
    }

    /// Cache key for a semantic rerank score, scoped to the embedding model,
    /// dimension, normalized query, chunk id, and current corpus version.
    pub fn rerank_score_key(
        &self,
        model: &str,
        dim: usize,
        query: &str,
        chunk_id: Uuid,
    ) -> String {
        sha256_hex(&format!(
            "rs|v={}|m={}|d={}|c={}|q={}",
            self.corpus_version(),
            model,
            dim,
            chunk_id,
            normalize_cache_key(query)
        ))
    }

    pub async fn get_rerank_score(&self, key: &str) -> Option<f64> {
        self.rerank_scores.get(key).await
    }

    pub async fn insert_rerank_score(&self, key: String, score: f64) {
        self.rerank_scores.insert(key, score).await;
    }

    pub fn rewrite_key(&self, model: &str, question: &str, history_digest: &str) -> String {
        sha256_hex(&format!(
            "rw|model={}|h={}|q={}",
            model,
            history_digest,
            normalize_cache_key(question)
        ))
    }

    pub async fn get_rewrite(&self, key: &str) -> Option<CachedRewrite> {
        self.rewrites.get(key).await
    }

    pub async fn insert_rewrite(&self, key: String, rewrite: CachedRewrite) {
        self.rewrites.insert(key, rewrite).await;
    }

    /// Acquire the per-response-key single-flight lock. Concurrent identical
    /// requests wait for the first one to finish and then read its cached result
    /// instead of issuing duplicate model calls.
    pub async fn response_lock(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = self
            .in_flight
            .get_with(key.to_string(), async {
                Arc::new(tokio::sync::Mutex::new(()))
            })
            .await;
        mutex.lock_owned().await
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

    fn record_hit_counters(&self, cached: &CachedChatResponse) {
        self.response_hits.fetch_add(1, Ordering::Relaxed);
        self.saved_input_tokens
            .fetch_add(cached.input_tokens, Ordering::Relaxed);
        self.saved_output_tokens
            .fetch_add(cached.output_tokens, Ordering::Relaxed);
    }

    pub async fn get_response(&self, key: &str) -> Option<CachedChatResponse> {
        if let Some(cached) = self.responses.get(key).await {
            self.record_hit_counters(&cached);
            return Some(cached);
        }

        // L2: persistent PostgreSQL mirror.
        let Some(pool) = self.pool.get() else {
            self.response_misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let row = match sqlx::query_as::<_, ResponseCacheRow>(
            "SELECT answer, used_rag, effective_query, sources, source_numbers,
                    input_tokens, output_tokens
             FROM response_cache
             WHERE cache_key = $1 AND expires_at > NOW()",
        )
        .bind(key)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                warn!(error = %e, "Persistent response cache lookup failed; treating as miss");
                None
            }
        };

        let Some(row) = row else {
            self.response_misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };

        let sources: Vec<RetrievedChunk> = match serde_json::from_value(row.sources) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to deserialize cached sources; discarding entry");
                Vec::new()
            }
        };
        let mut source_numbers: Vec<usize> =
            serde_json::from_value(row.source_numbers).unwrap_or_default();
        // Entries cached before source_numbers existed stored compacted sources;
        // fall back to sequential numbering for those legacy rows.
        if source_numbers.len() != sources.len() {
            source_numbers = (1..=sources.len()).collect();
        }
        let cached = CachedChatResponse {
            answer: row.answer,
            used_rag: row.used_rag,
            effective_query: row.effective_query,
            sources,
            source_numbers,
            input_tokens: row.input_tokens.max(0) as u64,
            output_tokens: row.output_tokens.max(0) as u64,
        };

        // Hydrate L1 and bump persisted hit metadata (best effort).
        self.responses.insert(key.to_string(), cached.clone()).await;
        if let Err(e) = sqlx::query(
            "UPDATE response_cache
             SET hit_count = hit_count + 1, last_hit_at = NOW()
             WHERE cache_key = $1",
        )
        .bind(key)
        .execute(pool)
        .await
        {
            warn!(error = %e, "Failed to update response_cache hit metadata");
        }

        self.record_hit_counters(&cached);
        Some(cached)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_response(
        &self,
        key: String,
        mode: &str,
        model: &str,
        workspace_path: Option<&str>,
        response: CachedChatResponse,
    ) {
        self.responses.insert(key.clone(), response.clone()).await;

        let Some(pool) = self.pool.get() else {
            return;
        };
        let sources = match serde_json::to_value(&response.sources) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "Failed to serialize cached sources; skipping persistent insert");
                return;
            }
        };
        let source_numbers = serde_json::to_value(&response.source_numbers)
            .unwrap_or_else(|_| serde_json::json!([]));
        let ttl_secs = self.response_ttl.as_secs().min(i64::MAX as u64) as i64;
        let expires_at = Utc::now() + chrono::Duration::seconds(ttl_secs.max(1));

        let result = sqlx::query(
            "INSERT INTO response_cache (
                cache_key, mode, model, workspace_path, answer, used_rag, effective_query,
                sources, source_numbers, input_tokens, output_tokens, created_at, expires_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NOW(), $12)
             ON CONFLICT (cache_key) DO UPDATE SET
                mode = EXCLUDED.mode,
                model = EXCLUDED.model,
                workspace_path = EXCLUDED.workspace_path,
                answer = EXCLUDED.answer,
                used_rag = EXCLUDED.used_rag,
                effective_query = EXCLUDED.effective_query,
                sources = EXCLUDED.sources,
                source_numbers = EXCLUDED.source_numbers,
                input_tokens = EXCLUDED.input_tokens,
                output_tokens = EXCLUDED.output_tokens,
                created_at = NOW(),
                expires_at = EXCLUDED.expires_at,
                last_hit_at = NULL,
                hit_count = 0",
        )
        .bind(&key)
        .bind(mode)
        .bind(model)
        .bind(workspace_path)
        .bind(&response.answer)
        .bind(response.used_rag)
        .bind(&response.effective_query)
        .bind(sources)
        .bind(source_numbers)
        .bind(response.input_tokens.min(i64::MAX as u64) as i64)
        .bind(response.output_tokens.min(i64::MAX as u64) as i64)
        .bind(expires_at)
        .execute(pool)
        .await;
        if let Err(e) = result {
            warn!(error = %e, "Failed to persist response to PostgreSQL cache");
        }
    }

    pub fn record_usage(&self, input_tokens: u64, output_tokens: u64) {
        self.total_input_tokens
            .fetch_add(input_tokens, Ordering::Relaxed);
        self.total_output_tokens
            .fetch_add(output_tokens, Ordering::Relaxed);
    }

    /// Record a model call (or cache hit) in the in-memory counters and the
    /// persistent `usage_events` ledger.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_usage_event(
        &self,
        mode: &str,
        model: &str,
        workspace_path: Option<&str>,
        input_tokens: u64,
        output_tokens: u64,
        cached: bool,
    ) {
        if !cached {
            self.record_usage(input_tokens, output_tokens);
        }
        let estimated_cost = if cached {
            0.0
        } else {
            estimate_cost_usd(model, input_tokens, output_tokens)
        };

        let Some(pool) = self.pool.get() else {
            return;
        };
        let result = sqlx::query(
            "INSERT INTO usage_events (
                id, mode, model, workspace_path, input_tokens, output_tokens,
                estimated_cost_usd, cached
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(Uuid::new_v4())
        .bind(mode)
        .bind(model)
        .bind(workspace_path)
        .bind(input_tokens.min(i64::MAX as u64) as i64)
        .bind(output_tokens.min(i64::MAX as u64) as i64)
        .bind(estimated_cost)
        .bind(cached)
        .execute(pool)
        .await;
        if let Err(e) = result {
            warn!(error = %e, "Failed to record usage event");
        }
    }

    pub async fn usage_summary(&self) -> UsageSummarySnapshot {
        let Some(pool) = self.pool.get() else {
            return UsageSummarySnapshot {
                today_input_tokens: self.total_input_tokens.load(Ordering::Relaxed),
                today_output_tokens: self.total_output_tokens.load(Ordering::Relaxed),
                cached_input_tokens_saved: self.saved_input_tokens.load(Ordering::Relaxed),
                cached_output_tokens_saved: self.saved_output_tokens.load(Ordering::Relaxed),
                ..UsageSummarySnapshot::default()
            };
        };
        let result = sqlx::query_as::<_, UsageSummaryRow>(
            "SELECT
                COALESCE(SUM(CASE WHEN created_at >= date_trunc('day', NOW()) AND NOT cached
                                  THEN input_tokens ELSE 0 END), 0)::BIGINT AS today_input_tokens,
                COALESCE(SUM(CASE WHEN created_at >= date_trunc('day', NOW()) AND NOT cached
                                  THEN output_tokens ELSE 0 END), 0)::BIGINT AS today_output_tokens,
                COALESCE(SUM(CASE WHEN created_at >= date_trunc('day', NOW()) AND NOT cached
                                  THEN 1 ELSE 0 END), 0)::BIGINT AS today_requests,
                COALESCE(SUM(CASE WHEN created_at >= date_trunc('month', NOW()) AND NOT cached
                                  THEN estimated_cost_usd ELSE 0 END), 0)::DOUBLE PRECISION AS month_cost_usd,
                COALESCE(SUM(CASE WHEN created_at >= date_trunc('month', NOW()) AND NOT cached
                                  THEN 1 ELSE 0 END), 0)::BIGINT AS month_requests,
                COUNT(*)::BIGINT AS total_requests,
                COALESCE(SUM(CASE WHEN cached THEN 1 ELSE 0 END), 0)::BIGINT AS cached_requests,
                COALESCE(SUM(CASE WHEN cached THEN input_tokens ELSE 0 END), 0)::BIGINT AS cached_input_tokens_saved,
                COALESCE(SUM(CASE WHEN cached THEN output_tokens ELSE 0 END), 0)::BIGINT AS cached_output_tokens_saved
             FROM usage_events",
        )
        .fetch_one(pool)
        .await;

        match result {
            Ok(row) => UsageSummarySnapshot {
                today_input_tokens: row.today_input_tokens.max(0) as u64,
                today_output_tokens: row.today_output_tokens.max(0) as u64,
                today_requests: row.today_requests.max(0) as u64,
                month_cost_usd: row.month_cost_usd.max(0.0),
                month_requests: row.month_requests.max(0) as u64,
                total_requests: row.total_requests.max(0) as u64,
                cached_requests: row.cached_requests.max(0) as u64,
                cached_input_tokens_saved: row.cached_input_tokens_saved.max(0) as u64,
                cached_output_tokens_saved: row.cached_output_tokens_saved.max(0) as u64,
            },
            Err(e) => {
                warn!(error = %e, "Failed to query usage summary");
                UsageSummarySnapshot::default()
            }
        }
    }

    pub async fn budget_status(
        &self,
        daily_token_budget: u64,
        monthly_cost_budget_usd: f64,
        warn_ratio: f64,
        enforcement: &str,
    ) -> BudgetStatus {
        let summary = self.usage_summary().await;
        let today_tokens = summary
            .today_input_tokens
            .saturating_add(summary.today_output_tokens);
        evaluate_budget(
            daily_token_budget,
            monthly_cost_budget_usd,
            warn_ratio,
            enforcement,
            today_tokens,
            summary.month_cost_usd,
        )
    }

    pub async fn list_usage_events(&self, limit: i64) -> Vec<UsageEventRecord> {
        let Some(pool) = self.pool.get() else {
            return Vec::new();
        };
        let limit = limit.clamp(1, 200);
        match sqlx::query_as::<_, UsageEventRecord>(
            "SELECT id, mode, model, input_tokens, output_tokens, estimated_cost_usd,
                    cached, created_at
             FROM usage_events
             ORDER BY created_at DESC
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                warn!(error = %e, "Failed to list usage events");
                Vec::new()
            }
        }
    }

    /// Delete the persistent usage ledger and reset in-memory usage counters.
    pub async fn reset_usage(&self) -> Result<(), sqlx::Error> {
        if let Some(pool) = self.pool.get() {
            sqlx::query("DELETE FROM usage_events").execute(pool).await?;
        }
        self.total_input_tokens.store(0, Ordering::Relaxed);
        self.total_output_tokens.store(0, Ordering::Relaxed);
        self.saved_input_tokens.store(0, Ordering::Relaxed);
        self.saved_output_tokens.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// Remove expired persistent cache rows and trim the oldest rows beyond
    /// `max_rows`. Returns the number of rows removed.
    pub async fn cleanup_expired(&self, max_rows: u64) -> Result<u64, sqlx::Error> {
        let Some(pool) = self.pool.get() else {
            return Ok(0);
        };
        let expired = sqlx::query("DELETE FROM response_cache WHERE expires_at <= NOW()")
            .execute(pool)
            .await?
            .rows_affected();
        let expired_queries = sqlx::query(
            "DELETE FROM query_embedding_cache WHERE expires_at <= NOW()",
        )
        .execute(pool)
        .await?
        .rows_affected();
        let expired_retrievals = sqlx::query(
            "DELETE FROM retrieval_cache WHERE expires_at <= NOW()",
        )
        .execute(pool)
        .await?
        .rows_affected();
        let retained = max_rows.clamp(1, i64::MAX as u64) as i64;
        let trimmed = sqlx::query(
            "DELETE FROM response_cache
             WHERE cache_key IN (
                SELECT cache_key FROM response_cache
                ORDER BY COALESCE(last_hit_at, created_at) ASC
                OFFSET $1
             )",
        )
        .bind(retained)
        .execute(pool)
        .await?
        .rows_affected();
        Ok(expired + expired_queries + expired_retrievals + trimmed)
    }

    pub async fn stats(&self) -> CacheStatsSnapshot {
        let hits = self.response_hits.load(Ordering::Relaxed);
        let misses = self.response_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        let persisted_response_entries = match self.pool.get() {
            Some(pool) => sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*)::BIGINT FROM response_cache WHERE expires_at > NOW()",
            )
            .fetch_one(pool)
            .await
            .unwrap_or(0)
            .max(0) as u64,
            None => 0,
        };
        CacheStatsSnapshot {
            cache_backend: self.cache_backend(),
            persisted_response_entries,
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
        self.rewrites.invalidate_all();
        if let Some(pool) = self.pool.get() {
            if let Err(e) = sqlx::query("DELETE FROM response_cache").execute(pool).await {
                warn!(error = %e, "Failed to clear persistent response_cache");
            }
        }
    }

    /// Clear all caches and reset in-memory cache counters. The persistent
    /// usage ledger is intentionally preserved (use `reset_usage` for that).
    pub async fn clear_all(&self) {
        self.query_embeddings.invalidate_all();
        self.retrievals.invalidate_all();
        self.rerank_scores.invalidate_all();
        self.responses.invalidate_all();
        self.rewrites.invalidate_all();
        self.clear_persistent_caches().await;
        let version = self.corpus_version.fetch_add(1, Ordering::Release) + 1;
        self.persist_corpus_version_now(version).await;
        self.response_hits.store(0, Ordering::Relaxed);
        self.response_misses.store(0, Ordering::Relaxed);
        self.total_input_tokens.store(0, Ordering::Relaxed);
        self.total_output_tokens.store(0, Ordering::Relaxed);
        self.saved_input_tokens.store(0, Ordering::Relaxed);
        self.saved_output_tokens.store(0, Ordering::Relaxed);
    }

    async fn clear_persistent_caches(&self) {
        let Some(pool) = self.pool.get() else {
            return;
        };
        for (label, sql) in [
            ("response_cache", "DELETE FROM response_cache"),
            ("query_embedding_cache", "DELETE FROM query_embedding_cache"),
            ("retrieval_cache", "DELETE FROM retrieval_cache"),
        ] {
            if let Err(e) = sqlx::query(sql).execute(pool).await {
                warn!(error = %e, table = label, "Failed to clear persistent cache table");
            }
        }
    }
}

/// Periodic housekeeping for the persistent response cache.
pub async fn run_cache_cleanup_loop(cache: Arc<RagCache>, max_rows: u64, interval: Duration) {
    if !cache.has_persistent_store() {
        return;
    }
    let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(30)));
    loop {
        ticker.tick().await;
        match cache.cleanup_expired(max_rows).await {
            Ok(0) => {}
            Ok(removed) => tracing::debug!(removed, "Pruned persistent response cache rows"),
            Err(e) => warn!(error = %e, "Persistent response cache cleanup failed"),
        }
    }
}

/// Rough per-model USD estimate used for monthly cost budgets. These are
/// intentionally conservative published-style list prices, not billing truth.
pub fn estimate_cost_usd(model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
    let lower = model.to_ascii_lowercase();
    let (input_price, output_price) = if lower.contains("pro") {
        (1.25_f64, 10.0_f64)
    } else if lower.contains("lite") {
        (0.10_f64, 0.40_f64)
    } else if lower.contains("flash") {
        (0.30_f64, 2.50_f64)
    } else {
        (0.30_f64, 2.50_f64)
    };
    (input_tokens as f64 * input_price + output_tokens as f64 * output_price) / 1_000_000.0
}

/// Evaluate daily token + monthly cost budgets. `0` limits mean unlimited.
/// `warn` mode only warns; `block` mode blocks once a limit is fully reached.
pub fn evaluate_budget(
    daily_token_budget: u64,
    monthly_cost_budget_usd: f64,
    warn_ratio: f64,
    enforcement: &str,
    today_tokens: u64,
    month_cost_usd: f64,
) -> BudgetStatus {
    let warn_ratio = if warn_ratio.is_finite() {
        warn_ratio.clamp(0.1, 1.0)
    } else {
        0.8
    };
    let hard_block = enforcement.eq_ignore_ascii_case("block");

    let mut messages: Vec<String> = Vec::new();
    let mut warning = false;
    let mut exceed = false;

    let daily_remaining_tokens = if daily_token_budget > 0 {
        let remaining = daily_token_budget.saturating_sub(today_tokens);
        let ratio = today_tokens as f64 / daily_token_budget as f64;
        if today_tokens >= daily_token_budget {
            exceed = true;
            messages.push(format!(
                "Daily token budget reached ({}/{} tokens used today).",
                today_tokens, daily_token_budget
            ));
        } else if ratio >= warn_ratio {
            warning = true;
            messages.push(format!(
                "Daily token budget is at {:.0}% ({}/{} tokens used today).",
                ratio * 100.0,
                today_tokens,
                daily_token_budget
            ));
        }
        Some(remaining)
    } else {
        None
    };

    let monthly_remaining_usd = if monthly_cost_budget_usd > 0.0 && monthly_cost_budget_usd.is_finite() {
        let remaining = (monthly_cost_budget_usd - month_cost_usd).max(0.0);
        let ratio = month_cost_usd / monthly_cost_budget_usd;
        if month_cost_usd >= monthly_cost_budget_usd {
            exceed = true;
            messages.push(format!(
                "Monthly cost budget reached (${:.4}/${:.2} estimated this month).",
                month_cost_usd, monthly_cost_budget_usd
            ));
        } else if ratio >= warn_ratio {
            warning = true;
            messages.push(format!(
                "Monthly cost budget is at {:.0}% (${:.4}/${:.2} estimated this month).",
                ratio * 100.0,
                month_cost_usd,
                monthly_cost_budget_usd
            ));
        }
        Some(remaining)
    } else {
        None
    };

    if exceed {
        BudgetStatus {
            state: if hard_block { "blocked" } else { "warning" },
            blocked: hard_block,
            message: Some(messages.join(" ")),
            daily_remaining_tokens,
            monthly_remaining_usd,
        }
    } else if warning {
        BudgetStatus {
            state: "warning",
            blocked: false,
            message: Some(messages.join(" ")),
            daily_remaining_tokens,
            monthly_remaining_usd,
        }
    } else {
        BudgetStatus {
            state: "ok",
            blocked: false,
            message: None,
            daily_remaining_tokens,
            monthly_remaining_usd,
        }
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
    async fn rerank_score_cache_is_versioned_normalized_and_cleared() {
        let cache = new_cache();
        let chunk_id = Uuid::new_v4();
        let key = cache.rerank_score_key("emb", 1536, "What is   EVA?", chunk_id);
        let normalized = cache.rerank_score_key("emb", 1536, "what is eva?", chunk_id);
        assert_eq!(key, normalized);
        assert_ne!(
            key,
            cache.rerank_score_key("emb", 1536, "what is eva?", Uuid::new_v4())
        );
        assert_ne!(
            key,
            cache.rerank_score_key("emb", 3072, "what is eva?", chunk_id)
        );

        assert_eq!(cache.get_rerank_score(&key).await, None);
        cache.insert_rerank_score(key.clone(), 0.82).await;
        assert_eq!(cache.get_rerank_score(&key).await, Some(0.82));

        cache.invalidate_retrieval();
        let key_after = cache.rerank_score_key("emb", 1536, "what is eva?", chunk_id);
        assert_ne!(key, key_after);
        assert_eq!(cache.get_rerank_score(&key_after).await, None);

        cache.insert_rerank_score(key_after.clone(), 0.77).await;
        cache.clear_all().await;
        assert_eq!(cache.get_rerank_score(&key_after).await, None);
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
                "rag",
                "gemini",
                None,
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
        assert_eq!(stats.cache_backend, "memory");

        cache.clear_all().await;
        assert_eq!(cache.stats().await.total_input_tokens, 0);
    }

    #[test]
    fn budget_evaluation_warns_and_blocks() {
        let ok = evaluate_budget(10_000, 0.0, 0.8, "warn", 1_000, 0.0);
        assert_eq!(ok.state, "ok");
        assert_eq!(ok.daily_remaining_tokens, Some(9_000));

        let warn = evaluate_budget(10_000, 0.0, 0.8, "warn", 8_500, 0.0);
        assert_eq!(warn.state, "warning");
        assert!(!warn.blocked);
        assert!(warn.message.unwrap().contains("85%"));

        let exceed_warn = evaluate_budget(10_000, 0.0, 0.8, "warn", 10_000, 0.0);
        assert_eq!(exceed_warn.state, "warning");
        assert!(!exceed_warn.blocked);

        let exceed_block = evaluate_budget(10_000, 0.0, 0.8, "block", 10_000, 0.0);
        assert_eq!(exceed_block.state, "blocked");
        assert!(exceed_block.blocked);

        let monthly = evaluate_budget(0, 1.0, 0.8, "block", 0, 1.25);
        assert_eq!(monthly.state, "blocked");
        assert_eq!(monthly.monthly_remaining_usd, Some(0.0));

        let unlimited = evaluate_budget(0, 0.0, 0.8, "block", 5_000_000, 99.0);
        assert_eq!(unlimited.state, "ok");
        assert_eq!(unlimited.daily_remaining_tokens, None);
    }

    #[test]
    fn cost_estimate_scales_by_model_class() {
        let flash = estimate_cost_usd("gemini-2.5-flash", 1_000_000, 1_000_000);
        let pro = estimate_cost_usd("gemini-2.5-pro", 1_000_000, 1_000_000);
        let lite = estimate_cost_usd("gemini-2.0-flash-lite", 1_000_000, 1_000_000);
        assert!(pro > flash);
        assert!(flash > lite);
        assert!(lite > 0.0);
        assert_eq!(estimate_cost_usd("gemini", 0, 0), 0.0);
    }
    #[tokio::test]
    async fn rewrite_cache_roundtrip_and_single_flight_lock() {
        let cache = std::sync::Arc::new(new_cache());
        let key = cache.rewrite_key("gemini", "Explain that again", "hist-a");
        assert!(cache.get_rewrite(&key).await.is_none());
        cache
            .insert_rewrite(
                key.clone(),
                CachedRewrite {
                    rewritten: "explain sampling".to_string(),
                    input_tokens: 40,
                    output_tokens: 10,
                },
            )
            .await;
        let hit = cache.get_rewrite(&key).await.expect("rewrite cache hit");
        assert_eq!(hit.rewritten, "explain sampling");
        assert_eq!(hit.input_tokens, 40);
        assert_ne!(
            key,
            cache.rewrite_key("gemini", "Explain that again", "hist-b")
        );

        // A second holder of the same response-key lock must wait until the
        // first guard is dropped (single-flight coalescing).
        let guard = cache.response_lock(&key).await;
        let cache_clone = cache.clone();
        let wait_key = key.clone();
        let waiter = tokio::spawn(async move {
            let _guard = cache_clone.response_lock(&wait_key).await;
            true
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "second request should wait on lock");
        drop(guard);
        let done = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter released")
            .expect("waiter join");
        assert!(done);

        cache.clear_all().await;
        assert!(cache.get_rewrite(&key).await.is_none());
    }

    /// PostgreSQL-backed integration test. Runs only when `FOLIO_TEST_DATABASE_URL`
    /// is set, so normal `cargo test` remains self-contained.
    #[tokio::test]
    async fn persistent_cache_survives_restart_shares_usage_and_clears_safely() {
        let Ok(url) = std::env::var("FOLIO_TEST_DATABASE_URL") else {
            eprintln!("skipping persistent cache DB test (FOLIO_TEST_DATABASE_URL not set)");
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("connect test database");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("run migrations");

        let cache_a = new_cache();
        cache_a.attach_pool(pool.clone());
        let epoch_before = cache_a
            .init_persistent_state()
            .await
            .expect("init cache state A");

        let unique = Uuid::new_v4();
        let question = format!("persistent question {unique}");
        let key = cache_a.response_key(
            "rag",
            "test-model",
            &question,
            "no-history",
            5,
            None,
            None,
            "v1",
        );
        cache_a
            .insert_response(
                key.clone(),
                "rag",
                "test-model",
                None,
                CachedChatResponse {
                    answer: format!("persisted answer {unique}"),
                    used_rag: true,
                    effective_query: Some(question.clone()),
                    sources: Vec::new(),
                    source_numbers: Vec::new(),
                    input_tokens: 321,
                    output_tokens: 123,
                },
            )
            .await;

        // A fresh cache instance ("process restart") reads through from Postgres.
        let cache_b = new_cache();
        cache_b.attach_pool(pool.clone());
        cache_b
            .init_persistent_state()
            .await
            .expect("init cache state B");
        let hit = cache_b.get_response(&key).await.expect("persisted hit");
        assert_eq!(hit.answer, format!("persisted answer {unique}"));
        assert_eq!(hit.input_tokens, 321);

        // Query embeddings and retrieval results also read through from Postgres.
        let persistent_query = format!("persistent query {unique}");
        cache_a
            .insert_query_embedding("test-embed", 2, &persistent_query, vec![0.25, 0.75])
            .await;
        let embedding = cache_b
            .get_query_embedding("test-embed", 2, &persistent_query)
            .await
            .expect("persisted query embedding");
        assert_eq!(embedding, vec![0.25, 0.75]);

        let retrieval_key = cache_a.retrieval_key(
            "test-embed",
            2,
            &persistent_query,
            5,
            None,
            None,
            "test-tuning",
        );
        let chunk = RetrievedChunk {
            chunk_id: Uuid::new_v4(),
            document_id: Uuid::new_v4(),
            file_name: "persisted.pdf".to_string(),
            file_path: "c:/assistant/persisted.pdf".to_string(),
            file_type: Some("pdf".to_string()),
            chunk_index: 0,
            content: format!("persisted chunk {unique}"),
            section_label: Some("Page 1".to_string()),
            heading: None,
            vector_distance: Some(0.2),
            fts_rank: None,
            rrf_score: 0.01,
        };
        cache_a
            .insert_retrieval(retrieval_key.clone(), vec![chunk])
            .await;
        let chunks = cache_b
            .get_retrieval(&retrieval_key)
            .await
            .expect("persisted retrieval");
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, format!("persisted chunk {unique}"));

        // Usage ledger persists and cache clear must NOT erase spend history.
        let unique_model = format!("test-budget-{unique}");
        cache_b
            .record_usage_event("rag", &unique_model, None, 500, 100, false)
            .await;
        let summary_before = cache_b.usage_summary().await;
        assert!(summary_before.total_requests >= 1);
        cache_b.clear_all().await;
        assert!(cache_b.get_response(&key).await.is_none());
        let persisted_usage: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM usage_events WHERE model = $1",
        )
        .bind(&unique_model)
        .fetch_one(&pool)
        .await
        .expect("count usage");
        assert_eq!(persisted_usage, 1, "clear_all must preserve usage events");

        // Corpus epoch is persisted and forces new keys after a restart.
        let cache_c = new_cache();
        cache_c.attach_pool(pool.clone());
        let epoch_after = cache_c
            .init_persistent_state()
            .await
            .expect("init cache state C");
        assert!(epoch_after > epoch_before);
        let key_after = cache_c.response_key(
            "rag",
            "test-model",
            &question,
            "no-history",
            5,
            None,
            None,
            "v1",
        );
        assert_ne!(key, key_after);

        // Clean up only rows created by this test.
        let _ = sqlx::query("DELETE FROM usage_events WHERE model = $1")
            .bind(&unique_model)
            .execute(&pool)
            .await;
    }

}
