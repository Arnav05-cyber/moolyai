use uuid::Uuid;
use chrono::{DateTime, Utc};

#[derive(sqlx::FromRow)]
pub struct Document {
    pub id: Uuid,
    pub file_name: String,
    pub file_path: String,
    pub file_hash: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}