pub mod dto;
pub mod errors;
pub mod jobs;
pub mod routes;
pub mod routes_ingest;

use std::time::Duration;

use axum::http::{HeaderValue, Method};
use axum::routing::{get, post};
use axum::Router;
use rig_core::providers::gemini::Gemini;
use sqlx::PgPool;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::runtime::RuntimeState;
use crate::services::chat_service::ChatService;
use crate::services::document_service::DocumentService;
use crate::services::ingestion_queue::IngestionQueue;
use crate::services::rag_service::RagService;
use jobs::JobStore;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub gemini_provider: Gemini,
    pub document_service: DocumentService,
    pub ingestion_queue: IngestionQueue,
    pub rag_service: RagService,
    pub chat_service: ChatService,
    pub runtime: RuntimeState,
    pub jobs: JobStore,
    pub embedding_model_name: String,
    pub parser_version: i32,
    pub backup_max_operations: usize,
    pub shell_timeout: Duration,
}

pub fn build_router(state: AppState) -> Router {
    let allowed_origins = [
        "http://localhost:5173",
        "http://127.0.0.1:5173",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "tauri://localhost",
    ];

    let origins: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();

    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    Router::new()
        .route("/api/health", get(routes::health))
        .route("/api/chat", post(routes::chat))
        .route("/api/chat/stream", post(routes::chat_stream))
        .route("/api/chat/jobs", post(routes::start_chat_job))
        .route("/api/chat/jobs/{id}", get(routes::get_chat_job))
        .route(
            "/api/chat/jobs/{id}/events",
            get(routes::stream_chat_job_events),
        )
        .route(
            "/api/chat/jobs/{id}/cancel",
            post(routes::cancel_chat_job),
        )
        .route("/api/approvals/{id}", post(routes::decide_approval))
        .route("/api/backups", get(routes::list_backups))
        .route("/api/backups/undo", post(routes::undo_last_action))
        .route(
            "/api/documents",
            get(routes::list_documents).delete(routes::clear_index),
        )
        .route("/api/documents/upload", post(routes::upload_documents))
        .route(
            "/api/documents/{id}",
            get(routes::get_document).delete(routes::delete_document),
        )
        .route("/api/documents/{id}/retry", post(routes::retry_document))
        .route("/api/ingest", post(routes_ingest::enqueue_ingest))
        .route("/api/ingest/jobs", get(routes_ingest::list_ingest_jobs))
        .route("/api/ingest/jobs/{id}", get(routes_ingest::get_ingest_job))
        .route(
            "/api/settings",
            get(routes::get_settings).patch(routes::update_settings),
        )
        .route("/api/workspace/folder", post(routes::change_watched_folder))
        .route("/api/workspace/preview", post(routes::preview_workspace_folder))
        .route("/api/workspace/files", get(routes::list_workspace_files))
        .route("/api/workspace/index", post(routes::apply_index_consent))
        .route("/api/workspace/file", get(routes::serve_workspace_file))
        .route(
            "/api/workspace/content",
            get(routes::get_workspace_content).put(routes::save_workspace_content),
        )
        .route("/api/workspace/open", post(routes::open_watched_folder))
        .route("/api/eval/run", post(routes::run_rag_eval))
        .route("/api/eval/history", get(routes::list_eval_runs))
        .route("/api/eval/datasets", get(routes::list_eval_datasets))
        .route("/api/cache/stats", get(routes::get_cache_stats))
        .route("/api/cache/clear", post(routes::clear_cache))
        .route("/api/usage/summary", get(routes::get_usage_summary))
        .route("/api/usage/events", get(routes::list_usage_events))
        .route("/api/usage/reset", post(routes::reset_usage_counters))
        .route("/api/workspace/status", get(routes::workspace_status))
        .route(
            "/api/workspace/cleanup",
            post(routes::cleanup_workspace),
        )
        .route(
            "/api/actions/templates",
            get(routes::list_action_templates),
        )
        .route(
            "/api/actions/templates/apply",
            post(routes::apply_action_template),
        )
        .route("/api/actions/batch-patch", post(routes::apply_batch_patch))
        .route(
            "/api/actions/undo-session",
            post(routes::undo_session_actions),
        )
        .route(
            "/api/schedules",
            get(routes::list_report_schedules).post(routes::create_report_schedule),
        )
        .route(
            "/api/schedules/{id}",
            axum::routing::patch(routes::update_report_schedule)
                .delete(routes::delete_report_schedule),
        )
        .route(
            "/api/schedules/{id}/run",
            post(routes::run_report_schedule),
        )
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
        .fallback(|| async { (axum::http::StatusCode::NOT_FOUND, "Not Found") })
}
