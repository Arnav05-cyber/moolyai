pub mod dto;
pub mod errors;
pub mod routes;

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

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub gemini_provider: Gemini,
    pub document_service: DocumentService,
    pub chat_service: ChatService,
    pub runtime: RuntimeState,
    pub embedding_model_name: String,
    pub parser_version: i32,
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
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    Router::new()
        .route("/api/health", get(routes::health))
        .route("/api/chat", post(routes::chat))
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
        .route(
            "/api/settings",
            get(routes::get_settings).patch(routes::update_settings),
        )
        .route("/api/workspace/folder", post(routes::change_watched_folder))
        .route("/api/workspace/open", post(routes::open_watched_folder))
        .route("/api/healthz", get(routes::health))
        // Suppress unused `delete` warning if axum routing changes
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
        .fallback(|| async { (axum::http::StatusCode::NOT_FOUND, "Not Found") })
}
