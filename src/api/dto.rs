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
    pub chunk_id: Uuid,
    pub file_name: String,
    /// Workspace-relative path suitable for opening in DocumentPanel.
    pub file_path: String,
    pub file_type: Option<String>,
    pub chunk_index: i32,
    pub section_label: Option<String>,
    pub heading: Option<String>,
    pub content: String,
    pub similarity: Option<f64>,
    pub rrf_score: f64,
    pub page_number: Option<i32>,
    /// Original 1-based citation number (`[Source N]`) for this excerpt.
    pub source_number: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatResponseDto {
    pub answer: String,
    pub used_rag: bool,
    pub effective_query: Option<String>,
    pub model: String,
    pub sources: Vec<SourceDto>,
    pub touched_paths: Vec<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached: bool,
    pub budget_warning: Option<String>,
}

/// Server-sent events for incremental RAG chat (`POST /api/chat/stream`).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatStreamEventDto {
    Meta {
        model: String,
        used_rag: bool,
        effective_query: Option<String>,
        sources: Vec<SourceDto>,
    },
    Delta {
        text: String,
    },
    Reset,
    Done {
        response: ChatResponseDto,
    },
    Error {
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<&'static str>,
    },
    Cancelled,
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
    pub partial_answer: Option<String>,
}

/// SSE envelope for `GET /api/chat/jobs/{id}/events`.
#[derive(Debug, Clone, Serialize)]
pub struct ChatJobEventEnvelope {
    pub seq: u64,
    #[serde(flatten)]
    pub event: ChatJobEventDto,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatJobEventDto {
    Snapshot {
        status: &'static str,
        pending_approval: Option<PendingApprovalDto>,
        partial_answer: String,
        response: Option<ChatResponseDto>,
        error: Option<String>,
    },
    Delta {
        text: String,
    },
    Reset,
    Approval {
        pending_approval: PendingApprovalDto,
    },
    Running,
    Done {
        response: ChatResponseDto,
    },
    Error {
        error: String,
    },
    Cancelled {
        partial_answer: String,
    },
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
    pub session_id: Option<String>,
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
pub struct IngestJobDto {
    pub id: Uuid,
    pub file_path: String,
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
}

impl From<crate::models::ingestion_job::IngestionJob> for IngestJobDto {
    fn from(job: crate::models::ingestion_job::IngestionJob) -> Self {
        Self {
            id: job.id,
            file_path: job.file_path,
            file_name: job.file_name,
            file_type: job.file_type,
            status: job.status,
            stage: job.stage,
            progress: job.progress,
            attempts: job.attempts,
            max_attempts: job.max_attempts,
            outcome: job.outcome,
            document_id: job.document_id,
            chunk_count: job.chunk_count,
            error: job.error,
            queued_at: job.queued_at,
            started_at: job.started_at,
            finished_at: job.finished_at,
            updated_at: job.updated_at,
            next_attempt_at: job.next_attempt_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct EnqueueIngestRequest {
    /// Workspace-relative path (or absolute path inside the active workspace).
    pub path: String,
    /// Optional caller-supplied idempotency key; repeating it returns the same job.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Optional retry budget override (1..=20).
    #[serde(default)]
    pub max_attempts: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct EnqueueIngestResponseDto {
    pub job: IngestJobDto,
    pub created: bool,
}

#[derive(Debug, Deserialize)]
pub struct IngestJobsQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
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
    pub response_cache_enabled: bool,
    pub query_expansion_enabled: bool,
    pub rerank_enabled: bool,
    pub rrf_k: f64,
    pub max_chunks_per_doc: usize,
    pub daily_token_budget: u64,
    pub monthly_cost_budget_usd: f64,
    pub budget_warn_ratio: f64,
    pub budget_enforcement: String,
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
    pub response_cache_enabled: Option<bool>,
    pub query_expansion_enabled: Option<bool>,
    pub rerank_enabled: Option<bool>,
    pub rrf_k: Option<f64>,
    pub max_chunks_per_doc: Option<usize>,
    pub daily_token_budget: Option<u64>,
    pub monthly_cost_budget_usd: Option<f64>,
    pub budget_warn_ratio: Option<f64>,
    pub budget_enforcement: Option<String>,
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
    #[serde(default)]
    pub purged_stale: u64,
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
    pub id: Option<Uuid>,
    pub dataset_name: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub total_cases: usize,
    pub k: usize,
    pub hit_rate: f64,
    pub mean_recall: f64,
    pub mrr: f64,
    pub mean_ndcg: f64,
    pub cases: Vec<EvalCaseResultDto>,
    pub feedback: Vec<String>,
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


#[derive(Debug, Serialize)]
pub struct EvalRunDto {
    pub id: Uuid,
    pub dataset_name: String,
    pub k: i32,
    pub total_cases: i32,
    pub hit_rate: f64,
    pub mean_recall: f64,
    pub mrr: f64,
    pub mean_ndcg: f64,
    pub created_at: DateTime<Utc>,
    pub config: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct EvalDatasetDto {
    pub name: String,
    pub path: String,
    pub case_count: usize,
}

#[derive(Debug, Serialize)]
pub struct CacheStatsDto {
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

#[derive(Debug, Serialize)]
pub struct WorkspaceStatusDto {
    pub watched_folder: String,
    pub auto_index: bool,
    pub indexed_in_workspace: u64,
    pub stale_outside_workspace: u64,
}

#[derive(Debug, Serialize)]
pub struct CleanupResponseDto {
    pub purged: u64,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct TemplateDto {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub default_extension: &'static str,
    pub placeholders: Vec<&'static str>,
}

#[derive(Debug, Deserialize)]
pub struct ApplyTemplateRequest {
    pub template_id: String,
    pub path: String,
    pub title: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub attendees: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchPatchRequest {
    pub edits: Vec<crate::actions::BatchPatchItem>,
}

#[derive(Debug, Deserialize)]
pub struct UndoSessionRequest {
    pub session_id: String,
}

#[derive(Debug, Serialize)]
pub struct UndoSessionResponseDto {
    pub status: &'static str,
    pub undone_count: usize,
    pub summaries: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateScheduleRequest {
    pub name: String,
    pub prompt: String,
    pub interval_minutes: i32,
    pub output_path: String,
    #[serde(default = "default_schedule_enabled")]
    pub enabled: bool,
}

fn default_schedule_enabled() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct UpdateScheduleRequest {
    pub enabled: bool,
}


#[derive(Debug, Serialize)]
pub struct UsageSummaryDto {
    pub today_input_tokens: u64,
    pub today_output_tokens: u64,
    pub today_total_tokens: u64,
    pub today_requests: u64,
    pub month_cost_usd: f64,
    pub month_requests: u64,
    pub total_requests: u64,
    pub cached_requests: u64,
    pub cached_input_tokens_saved: u64,
    pub cached_output_tokens_saved: u64,
    pub daily_token_budget: u64,
    pub monthly_cost_budget_usd: f64,
    pub budget_warn_ratio: f64,
    pub budget_enforcement: String,
    pub budget_state: &'static str,
    pub budget_blocked: bool,
    pub budget_message: Option<String>,
    pub daily_remaining_tokens: Option<u64>,
    pub monthly_remaining_usd: Option<f64>,
    pub cache_backend: &'static str,
}

#[derive(Debug, Serialize)]
pub struct UsageEventDto {
    pub id: Uuid,
    pub mode: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub estimated_cost_usd: f64,
    pub cached: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct UsageEventsQuery {
    pub limit: Option<i64>,
}
