export interface HealthResponse {
  status: string;
  db: string;
  watched_folder: string;
  parser_version: number;
}

export interface ChatHistoryMessage {
  role: "user" | "assistant";
  content: string;
}

export interface SourceItem {
  document_id: string;
  chunk_id: string;
  file_name: string;
  /** Workspace-relative path for opening the source in DocumentPanel. */
  file_path: string;
  file_type: string | null;
  chunk_index: number;
  section_label: string | null;
  heading: string | null;
  content: string;
  similarity: number | null;
  rrf_score: number;
  page_number: number | null;
  /** Original 1-based `[Source N]` number; sources may be filtered. */
  source_number: number;
}

export interface ChatRequest {
  message: string;
  history: ChatHistoryMessage[];
  top_k?: number;
  model?: string;
  file_type?: string;
  path_prefix?: string;
}

export interface ChatResponse {
  answer: string;
  used_rag: boolean;
  effective_query: string | null;
  model: string;
  sources: SourceItem[];
  touched_paths: string[];
  input_tokens: number;
  output_tokens: number;
  cached: boolean;
  budget_warning: string | null;
}

export interface PendingApproval {
  id: string;
  tool: string;
  summary: string;
  targets: string[];
  preview: string;
  is_destructive: boolean;
}

export interface ChatJobStart {
  job_id: string;
}

export type ChatJobStatus =
  | "running"
  | "awaiting_approval"
  | "done"
  | "error"
  | "cancelled";

export interface ChatJobResponse {
  job_id: string;
  status: ChatJobStatus;
  pending_approval: PendingApproval | null;
  response: ChatResponse | null;
  error: string | null;
  partial_answer?: string | null;
}

export interface ChatJobSnapshotEvent {
  seq: number;
  type: "snapshot";
  status: ChatJobStatus;
  pending_approval: PendingApproval | null;
  partial_answer: string;
  response: ChatResponse | null;
  error: string | null;
}

export interface ChatJobDeltaEvent {
  seq: number;
  type: "delta";
  text: string;
}

export interface ChatJobResetEvent {
  seq: number;
  type: "reset";
}

export interface ChatJobApprovalEvent {
  seq: number;
  type: "approval";
  pending_approval: PendingApproval;
}

export interface ChatJobRunningEvent {
  seq: number;
  type: "running";
}

export interface ChatJobDoneEvent {
  seq: number;
  type: "done";
  response: ChatResponse;
}

export interface ChatJobErrorEvent {
  seq: number;
  type: "error";
  error: string;
}

export interface ChatJobCancelledEvent {
  seq: number;
  type: "cancelled";
  partial_answer: string;
}

export type ChatJobEvent =
  | ChatJobSnapshotEvent
  | ChatJobDeltaEvent
  | ChatJobResetEvent
  | ChatJobApprovalEvent
  | ChatJobRunningEvent
  | ChatJobDoneEvent
  | ChatJobErrorEvent
  | ChatJobCancelledEvent;

export interface BackupItem {
  operation_id: string;
  timestamp: string;
  tool: string;
  summary: string;
  session_id?: string | null;
}

export interface UndoResponse {
  status: "undone" | "empty";
  operation_id: string | null;
  summary: string | null;
  restored_count: number;
  removed_count: number;
}

export type DocumentStatus = "indexed" | "processing" | "failed";

export interface DocumentSummary {
  id: string;
  file_name: string;
  file_path: string;
  file_type: string | null;
  status: DocumentStatus;
  last_error: string | null;
  page_count: number | null;
  chunk_count: number;
  created_at: string;
  updated_at: string;
}

export interface UploadResponse {
  uploaded: string[];
  rejected: string[];
}

export interface ModelOption {
  id: string;
  label: string;
}

export interface ChunkPreview {
  chunk_index: number;
  section_label: string | null;
  heading: string | null;
  content: string;
}

export interface DocumentDetail {
  id: string;
  file_name: string;
  file_path: string;
  file_type: string | null;
  status: DocumentStatus;
  last_error: string | null;
  page_count: number | null;
  updated_at: string;
  chunks: ChunkPreview[];
}

export interface DeleteDocumentResponse {
  status: string;
  message: string;
  deleted_file: boolean;
  pruned_embedding_cache: number;
}

export interface SettingsResponse {
  watched_folder: string;
  completion_model: string;
  available_models: ModelOption[];
  embedding_model: string;
  retrieval_top_k: number;
  auto_index: boolean;
  response_cache_enabled: boolean;
  query_expansion_enabled: boolean;
  rerank_enabled: boolean;
  rrf_k: number;
  max_chunks_per_doc: number;
  daily_token_budget: number;
  monthly_cost_budget_usd: number;
  budget_warn_ratio: number;
  budget_enforcement: string;
  parser_version: number;
  indexed_count: number;
  processing_count: number;
  failed_count: number;
}

export interface UpdateSettingsRequest {
  completion_model?: string;
  retrieval_top_k?: number;
  auto_index?: boolean;
  response_cache_enabled?: boolean;
  query_expansion_enabled?: boolean;
  rerank_enabled?: boolean;
  rrf_k?: number;
  max_chunks_per_doc?: number;
  daily_token_budget?: number;
  monthly_cost_budget_usd?: number;
  budget_warn_ratio?: number;
  budget_enforcement?: string;
}

export interface FolderPreview {
  folder: string;
  total_files: number;
  total_bytes: number;
  truncated: boolean;
  counts_by_type: Record<string, number>;
  sample_files: string[];
}

export interface WorkspaceFolderResponse {
  watched_folder: string;
  status: string;
  auto_index: boolean;
  preview: FolderPreview;
  purged_stale: number;
}

export interface WorkspaceFileEntry {
  relative_path: string;
  file_name: string;
  file_type: string;
  size_bytes: number;
  indexed: boolean;
  status: string | null;
  document_id: string | null;
}

export interface WorkspaceContent {
  path: string;
  file_name: string;
  file_type: string | null;
  editable: boolean;
  size_bytes: number;
  raw_text: string | null;
  extracted_markdown: string | null;
  page_count: number | null;
  pdf_title: string | null;
  pdf_author: string | null;
}

export interface EvalCaseResult {
  query: string;
  hit: boolean;
  recall: number;
  reciprocal_rank: number;
  ndcg: number;
  retrieved_files: string[];
}

export interface EvalSummary {
  id: string | null;
  dataset_name: string | null;
  created_at: string | null;
  total_cases: number;
  k: number;
  hit_rate: number;
  mean_recall: number;
  mrr: number;
  mean_ndcg: number;
  cases: EvalCaseResult[];
  feedback: string[];
}

export interface EvalRun {
  id: string;
  dataset_name: string;
  k: number;
  total_cases: number;
  hit_rate: number;
  mean_recall: number;
  mrr: number;
  mean_ndcg: number;
  created_at: string;
  config: Record<string, unknown>;
}

export interface EvalDataset {
  name: string;
  path: string;
  case_count: number;
}

export interface ClearIndexResponse {
  deleted_documents: number;
}

export interface ActionAck {
  status: string;
  message: string;
}


export interface CacheStats {
  cache_backend: string;
  persisted_response_entries: number;
  query_entries: number;
  retrieval_entries: number;
  response_entries: number;
  response_hits: number;
  response_misses: number;
  response_hit_rate: number;
  total_input_tokens: number;
  total_output_tokens: number;
  saved_input_tokens: number;
  saved_output_tokens: number;
  corpus_version: number;
}

export interface UsageSummary {
  today_input_tokens: number;
  today_output_tokens: number;
  today_total_tokens: number;
  today_requests: number;
  month_cost_usd: number;
  month_requests: number;
  total_requests: number;
  cached_requests: number;
  cached_input_tokens_saved: number;
  cached_output_tokens_saved: number;
  daily_token_budget: number;
  monthly_cost_budget_usd: number;
  budget_warn_ratio: number;
  budget_enforcement: string;
  budget_state: "ok" | "warning" | "blocked";
  budget_blocked: boolean;
  budget_message: string | null;
  daily_remaining_tokens: number | null;
  monthly_remaining_usd: number | null;
  cache_backend: string;
}

export interface UsageEvent {
  id: string;
  mode: string;
  model: string;
  input_tokens: number;
  output_tokens: number;
  estimated_cost_usd: number;
  cached: boolean;
  created_at: string;
}

export interface WorkspaceStatus {
  watched_folder: string;
  auto_index: boolean;
  indexed_in_workspace: number;
  stale_outside_workspace: number;
}

export interface CleanupResponse {
  purged: number;
  message: string;
}

export interface ActionTemplate {
  id: string;
  name: string;
  description: string;
  default_extension: string;
  placeholders: string[];
}

export interface ApplyTemplateRequest {
  template_id: string;
  path: string;
  title: string;
  date?: string;
  attendees?: string;
  context?: string;
}

export interface BatchPatchEdit {
  path: string;
  find: string;
  replace: string;
  replace_all?: boolean;
}

export interface UndoSessionResponse {
  status: "undone" | "empty";
  undone_count: number;
  summaries: string[];
}

export interface ReportSchedule {
  id: string;
  name: string;
  prompt: string;
  interval_minutes: number;
  output_path: string;
  enabled: boolean;
  last_run_at: string | null;
  next_run_at: string;
  last_status: string | null;
  last_output_path: string | null;
  created_at: string;
}

export interface CreateScheduleRequest {
  name: string;
  prompt: string;
  interval_minutes: number;
  output_path: string;
  enabled?: boolean;
}


export interface CitationFocus {
  chunkId?: string | null;
  chunkIndex?: number | null;
  sectionLabel?: string | null;
  heading?: string | null;
  pageNumber?: number | null;
  excerpt?: string | null;
}
