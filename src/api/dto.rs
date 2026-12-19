use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub db: &'static str,
    pub watched_folder: String,
    pub parser_version: i32,
}

#[derive(Debug, Deserialize)]
pub struct ChatMessageDto {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<ChatMessageDto>,
    pub top_k: Option<i64>,
    pub model: Option<String>,
    pub file_type: Option<String>,
    pub path_prefix: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SourceDto {
    pub document_id: Uuid,
    pub file_name: String,
    pub file_type: Option<String>,
    pub chunk_index: i32,
    pub section_label: Option<String>,
    pub heading: Option<String>,
    pub content: String,
    pub similarity: Option<f64>,
    pub rrf_score: f64,
}

#[derive(Debug, Serialize)]
pub struct ChatResponseDto {
    pub answer: String,
    pub used_rag: bool,
    pub effective_query: Option<String>,
    pub model: String,
    pub sources: Vec<SourceDto>,
}

#[derive(Debug, Deserialize)]
pub struct DocumentListQuery {
    pub q: Option<String>,
    pub status: Option<String>,
    pub file_type: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DocumentSummaryDto {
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

#[derive(Debug, Serialize)]
pub struct ChunkPreviewDto {
    pub chunk_index: i32,
    pub section_label: Option<String>,
    pub heading: Option<String>,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct DocumentDetailDto {
    pub id: Uuid,
    pub file_name: String,
    pub file_path: String,
    pub file_type: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
    pub page_count: Option<i32>,
    pub updated_at: DateTime<Utc>,
    pub chunks: Vec<ChunkPreviewDto>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteDocumentQuery {
    #[serde(default)]
    pub delete_file: bool,
}

#[derive(Debug, Serialize)]
pub struct UploadResponseDto {
    pub uploaded: Vec<String>,
    pub rejected: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ClearIndexResponseDto {
    pub deleted_documents: u64,
}

#[derive(Debug, Serialize)]
pub struct ModelOptionDto {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Serialize)]
pub struct SettingsResponseDto {
    pub watched_folder: String,
    pub completion_model: String,
    pub available_models: Vec<ModelOptionDto>,
    pub embedding_model: String,
    pub retrieval_top_k: i64,
    pub indexed_count: i64,
    pub processing_count: i64,
    pub failed_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSettingsRequest {
    pub completion_model: Option<String>,
    pub retrieval_top_k: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ChangeFolderRequest {
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceFolderResponseDto {
    pub watched_folder: String,
    pub status: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ActionAckDto {
    pub status: &'static str,
    pub message: String,
}
