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
  file_name: string;
  file_type: string | null;
  chunk_index: number;
  section_label: string | null;
  heading: string | null;
  content: string;
  similarity: number | null;
  rrf_score: number;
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

export type ChatJobStatus = "running" | "awaiting_approval" | "done" | "error";

export interface ChatJobResponse {
  job_id: string;
  status: ChatJobStatus;
  pending_approval: PendingApproval | null;
  response: ChatResponse | null;
  error: string | null;
}

export interface BackupItem {
  operation_id: string;
  timestamp: string;
  tool: string;
  summary: string;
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
  parser_version: number;
  indexed_count: number;
  processing_count: number;
  failed_count: number;
}

export interface UpdateSettingsRequest {
  completion_model?: string;
  retrieval_top_k?: number;
  auto_index?: boolean;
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
  total_cases: number;
  k: number;
  hit_rate: number;
  mean_recall: number;
  mrr: number;
  mean_ndcg: number;
  cases: EvalCaseResult[];
}

export interface ClearIndexResponse {
  deleted_documents: number;
}

export interface ActionAck {
  status: string;
  message: string;
}
