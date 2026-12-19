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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
pub struct ChatResponseDto {
    pub answer: String,
    pub used_rag: bool,
    pub effective_query: Option<String>,
    pub model: String,
    pub sources: Vec<SourceDto>,
    pub touched_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingApprovalDto {
    pub id: String,
    pub tool: String,
    pub summary: String,
    pub targets: Vec<String>,
    pub preview: String,
    pub is_destructive: bool,
}

#[derive(Debug, Serialize)]
pub struct ChatJobStartDto {
    pub job_id: String,
}

#[derive(Debug, Serialize)]
pub struct ChatJobResponseDto {
    pub job_id: String,
    pub status: &'static str,
    pub pending_approval: Option<PendingApprovalDto>,
    pub response: Option<ChatResponseDto>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ApprovalDecisionRequest {
    pub approve: bool,
}

#[derive(Debug, Serialize)]
pub struct BackupItemDto {
    pub operation_id: String,
    pub timestamp: DateTime<Utc>,
    pub tool: String,
    pub summary: String,
}

#[derive(Debug, Serialize)]
pub struct UndoResponseDto {
    pub status: &'static str,
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub restored_count: usize,
    pub removed_count: usize,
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
    pub auto_index: bool,
    pub parser_version: i32,
    pub indexed_count: i64,
    pub processing_count: i64,
    pub failed_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSettingsRequest {
    pub completion_model: Option<String>,
    pub retrieval_top_k: Option<i64>,
    pub auto_index: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ChangeFolderRequest {
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceFolderResponseDto {
    pub watched_folder: String,
    pub status: &'static str,
    pub auto_index: bool,
    pub preview: crate::runtime::FolderPreview,
}

#[derive(Debug, Deserialize)]
pub struct WorkspacePathQuery {
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceContentDto {
    pub path: String,
    pub file_name: String,
    pub file_type: Option<String>,
    pub editable: bool,
    pub size_bytes: u64,
    pub raw_text: Option<String>,
    pub extracted_markdown: Option<String>,
    pub page_count: Option<usize>,
    pub pdf_title: Option<String>,
    pub pdf_author: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SaveWorkspaceContentRequest {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceFileEntryDto {
    pub relative_path: String,
    pub file_name: String,
    pub file_type: String,
    pub size_bytes: u64,
    pub indexed: bool,
    pub status: Option<String>,
    pub document_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct IndexConsentRequest {
    /// "all" (index everything + enable auto_index), "selected" (index only `paths`), or "off" (disable auto_index).
    pub mode: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct EvalCaseInputDto {
    pub query: String,
    pub expected_files: Vec<String>,
    #[serde(default)]
    pub file_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RunEvalRequest {
    pub dataset_path: Option<String>,
    pub cases: Option<Vec<EvalCaseInputDto>>,
    pub top_k: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct EvalCaseResultDto {
    pub query: String,
    pub hit: bool,
    pub recall: f64,
    pub reciprocal_rank: f64,
    pub ndcg: f64,
    pub retrieved_files: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct EvalSummaryDto {
    pub total_cases: usize,
    pub k: usize,
    pub hit_rate: f64,
    pub mean_recall: f64,
    pub mrr: f64,
    pub mean_ndcg: f64,
    pub cases: Vec<EvalCaseResultDto>,
}

#[derive(Debug, Serialize)]
pub struct DeleteDocumentResponseDto {
    pub status: &'static str,
    pub message: String,
    pub deleted_file: bool,
    pub pruned_embedding_cache: u64,
}

#[derive(Debug, Serialize)]
pub struct ActionAckDto {
    pub status: &'static str,
    pub message: String,
}
