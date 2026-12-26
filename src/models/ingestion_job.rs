use chrono::{DateTime, Utc};
use sqlx::FromRow;
use uuid::Uuid;

pub const INGEST_JOB_QUEUED: &str = "queued";
pub const INGEST_JOB_RUNNING: &str = "running";
pub const INGEST_JOB_SUCCEEDED: &str = "succeeded";
pub const INGEST_JOB_FAILED: &str = "failed";

pub const INGEST_STAGE_QUEUED: &str = "queued";
pub const INGEST_STAGE_EXTRACTING: &str = "extracting";
pub const INGEST_STAGE_EMBEDDING: &str = "embedding";
pub const INGEST_STAGE_STORING: &str = "storing";
pub const INGEST_STAGE_DONE: &str = "done";
pub const INGEST_STAGE_FAILED: &str = "failed";

/// Durable background ingestion job row (see `ingestion_jobs` migration).
#[derive(Debug, Clone, FromRow)]
pub struct IngestionJob {
    pub id: Uuid,
    pub idempotency_key: Option<String>,
    pub file_path: String,
    pub source_path: Option<String>,
    pub workspace_root: Option<String>,
    pub rerun_requested: bool,
    pub file_name: String,
    pub file_type: Option<String>,
    pub status: String,
    pub stage: String,
    pub progress: i32,
    pub attempts: i32,
    pub max_attempts: i32,
    pub outcome: Option<String>,
    pub document_id: Option<Uuid>,
    pub chunk_count: Option<i32>,
    pub error: Option<String>,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub next_attempt_at: DateTime<Utc>,
    pub locked_by: Option<String>,
    pub locked_at: Option<DateTime<Utc>>,
    pub lease_expires_at: Option<DateTime<Utc>>,
}

impl IngestionJob {
    pub fn is_terminal(&self) -> bool {
        self.status == INGEST_JOB_SUCCEEDED || self.status == INGEST_JOB_FAILED
    }
}
