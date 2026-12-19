use chrono::{DateTime, Utc};
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Document {
    pub id: Uuid,
    pub file_name: String,
    pub file_path: String,
    pub file_hash: Option<String>,
    pub file_type: Option<String>,
    pub parser_version: Option<i32>,
    pub status: String,
    pub last_error: Option<String>,
    pub page_count: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Summary projection for the Library table API (includes aggregated chunk count).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DocumentSummary {
    pub id: Uuid,
    pub file_name: String,
    pub file_path: String,
    pub file_type: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
    pub page_count: Option<i32>,
    pub chunk_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
