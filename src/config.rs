use std::env;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub database_url: String,
    pub assistant_dir: PathBuf,
    pub embedding_model: String,
    pub embedding_dim: u64,
    pub completion_model: String,
    pub chunk_size: usize,
    pub chunk_overlap: usize,
    pub embedding_batch_size: usize,
    pub embedding_max_retries: usize,
    pub parser_version: i32,
    pub retrieval_top_k: i64,
    pub retrieval_candidates: i64,
    pub max_chunks_per_doc: usize,
    pub max_cosine_distance: Option<f64>,
    pub rrf_k: f64,
    pub max_history_turns: usize,
    pub query_cache_capacity: u64,
    pub query_cache_ttl: Duration,
    pub retrieval_cache_capacity: u64,
    pub retrieval_cache_ttl: Duration,
    pub response_cache_capacity: u64,
    pub response_cache_ttl: Duration,
    pub cache_backend: String,
    pub cache_cleanup_interval: Duration,
    pub db_max_connections: u32,
    pub db_acquire_timeout: Duration,
    pub backup_max_operations: usize,
    pub shell_timeout: Duration,
    pub max_file_size_bytes: u64,
    pub extraction_timeout: Duration,
    pub api_host: String,
    pub api_port: u16,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
        let database_url =
            env::var("DATABASE_URL").map_err(|_| "DATABASE_URL not found in .env".to_string())?;

        // Fail fast if Gemini credentials are missing.
        env::var("GEMINI_API_KEY").map_err(|_| "GEMINI_API_KEY not found in .env".to_string())?;

        let assistant_dir = PathBuf::from(
            env::var("ASSISTANT_DIR").unwrap_or_else(|_| "C:/assistant".to_string()),
        );

        let chunk_size = parse_env("CHUNK_SIZE", 1500usize)?;
        let chunk_overlap = parse_env("CHUNK_OVERLAP", 200usize)?;
        if chunk_overlap >= chunk_size {
            return Err(format!(
                "CHUNK_OVERLAP ({}) must be smaller than CHUNK_SIZE ({})",
                chunk_overlap, chunk_size
            ));
        }

        let max_cosine_distance = match env::var("MAX_COSINE_DISTANCE") {
            Ok(v) if v.trim().is_empty() || v.eq_ignore_ascii_case("none") => None,
            Ok(v) => Some(
                v.trim()
                    .parse::<f64>()
                    .map_err(|e| format!("Invalid MAX_COSINE_DISTANCE '{}': {}", v, e))?,
            ),
            Err(_) => Some(0.48),
        };

        Ok(Self {
            database_url,
            assistant_dir,
            embedding_model: env::var("EMBEDDING_MODEL")
                .unwrap_or_else(|_| rig_core::providers::gemini::EMBEDDING_001.to_string()),
            embedding_dim: parse_env("EMBEDDING_DIM", 1536u64)?,
            completion_model: env::var("COMPLETION_MODEL").unwrap_or_else(|_| {
                rig_core::providers::gemini::completion::GEMINI_3_FLASH_PREVIEW.to_string()
            }),
            chunk_size,
            chunk_overlap,
            embedding_batch_size: parse_env("EMBEDDING_BATCH_SIZE", 64usize)?.max(1),
            embedding_max_retries: parse_env("EMBEDDING_MAX_RETRIES", 3usize)?,
            parser_version: parse_env("PARSER_VERSION", 2i32)?,
            retrieval_top_k: parse_env("RETRIEVAL_TOP_K", 5i64)?.max(1),
            retrieval_candidates: parse_env("RETRIEVAL_CANDIDATES", 20i64)?.max(5),
            max_chunks_per_doc: parse_env("MAX_CHUNKS_PER_DOC", 2usize)?.max(1),
            max_cosine_distance,
            rrf_k: parse_env("RRF_K", 60.0f64)?,
            max_history_turns: parse_env("MAX_HISTORY_TURNS", 8usize)?,
            query_cache_capacity: parse_env("QUERY_CACHE_CAPACITY", 256u64)?,
            query_cache_ttl: Duration::from_secs(parse_env("QUERY_CACHE_TTL_SECS", 600u64)?),
            retrieval_cache_capacity: parse_env("RETRIEVAL_CACHE_CAPACITY", 128u64)?,
            retrieval_cache_ttl: Duration::from_secs(parse_env(
                "RETRIEVAL_CACHE_TTL_SECS",
                120u64,
            )?),
            response_cache_capacity: parse_env("RESPONSE_CACHE_CAPACITY", 256u64)?,
            response_cache_ttl: Duration::from_secs(parse_env(
                "RESPONSE_CACHE_TTL_SECS",
                900u64,
            )?),
            cache_backend: match env::var("CACHE_BACKEND") {
                Ok(v) if v.trim().eq_ignore_ascii_case("memory") => "memory".to_string(),
                _ => "postgres".to_string(),
            },
            cache_cleanup_interval: Duration::from_secs(parse_env(
                "CACHE_CLEANUP_INTERVAL_SECS",
                300u64,
            )?),
            db_max_connections: parse_env("DB_MAX_CONNECTIONS", 10u32)?.max(1),
            db_acquire_timeout: Duration::from_secs(parse_env("DB_ACQUIRE_TIMEOUT_SECS", 10u64)?),
            backup_max_operations: parse_env("BACKUP_MAX_OPERATIONS", 50usize)?.max(1),
            shell_timeout: Duration::from_secs(parse_env("SHELL_TIMEOUT_SECS", 60u64)?.max(1)),
            max_file_size_bytes: parse_env("MAX_FILE_SIZE_MB", 50u64)?
                .max(1)
                .saturating_mul(1024 * 1024),
            extraction_timeout: Duration::from_secs(
                parse_env("EXTRACTION_TIMEOUT_SECS", 120u64)?.max(1),
            ),
            api_host: env::var("API_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
            api_port: parse_env("API_PORT", 3001u16)?,
        })
    }
}

fn parse_env<T: std::str::FromStr>(key: &str, default: T) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    match env::var(key) {
        Ok(val) if !val.trim().is_empty() => val
            .trim()
            .parse::<T>()
            .map_err(|e| format!("Invalid {}='{}': {}", key, val, e)),
        _ => Ok(default),
    }
}
