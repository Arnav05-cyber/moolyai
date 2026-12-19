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

export interface SettingsResponse {
  watched_folder: string;
  completion_model: string;
  available_models: ModelOption[];
  embedding_model: string;
  retrieval_top_k: number;
  indexed_count: number;
  processing_count: number;
  failed_count: number;
}

export interface UpdateSettingsRequest {
  completion_model?: string;
  retrieval_top_k?: number;
}

export interface ClearIndexResponse {
  deleted_documents: number;
}

export interface WorkspaceFolderResponse {
  watched_folder: string;
  status: string;
}

export interface ActionAck {
  status: string;
  message: string;
}
