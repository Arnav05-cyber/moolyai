use std::path::{Path, PathBuf};

use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use tracing::{info, warn};
use uuid::Uuid;

use crate::extractors::SupportedFormat;
use crate::runtime::{self, AVAILABLE_MODELS};
use crate::services::chat_service::ConversationHistory;

use super::dto::*;
use super::errors::ApiError;
use super::AppState;

pub async fn health(State(state): State<AppState>) -> Result<Json<HealthResponse>, ApiError> {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();

    let watched_folder = state
        .runtime
        .settings
        .read()
        .await
        .watched_folder
        .to_string_lossy()
        .to_string();

    Ok(Json(HealthResponse {
        status: "ok",
        db: if db_ok { "connected" } else { "error" },
        watched_folder,
        parser_version: state.parser_version,
    }))
}

pub async fn chat(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatResponseDto>, ApiError> {
    let message = req.message.trim();
    if message.is_empty() {
        return Err(ApiError::bad_request("Message must not be empty"));
    }

    let settings = state.runtime.settings.read().await.clone();
    let top_k = req.top_k.unwrap_or(settings.retrieval_top_k).clamp(1, 15);
    let model_id = req
        .model
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&settings.completion_model)
        .to_string();

    let completion_model = state.gemini_provider.completion(&model_id).erase();

    // Rebuild a bounded ConversationHistory from client-supplied turn pairs.
    let mut history = ConversationHistory::new(8);
    let mut pending_user: Option<String> = None;
    for item in req.history {
        match item.role.to_ascii_lowercase().as_str() {
            "user" => pending_user = Some(item.content),
            "assistant" => {
                if let Some(u) = pending_user.take() {
                    history.push(u, item.content);
                }
            }
            _ => {}
        }
    }

    let resp = state
        .chat_service
        .answer_rag_only(
            message,
            &history,
            Some(completion_model),
            top_k,
            req.file_type.as_deref(),
            req.path_prefix.as_deref(),
        )
        .await?;

    let sources = resp
        .sources
        .into_iter()
        .map(|s| SourceDto {
            document_id: s.document_id,
            file_name: s.file_name,
            file_type: s.file_type,
            chunk_index: s.chunk_index,
            section_label: s.section_label,
            heading: s.heading,
            content: s.content,
            similarity: s.vector_distance.map(|d| (1.0 - d).clamp(0.0, 1.0)),
            rrf_score: s.rrf_score,
        })
        .collect();

    Ok(Json(ChatResponseDto {
        answer: resp.answer,
        used_rag: resp.used_rag,
        effective_query: resp.effective_query,
        model: model_id,
        sources,
    }))
}

pub async fn list_documents(
    State(state): State<AppState>,
    Query(params): Query<DocumentListQuery>,
) -> Result<Json<Vec<DocumentSummaryDto>>, ApiError> {
    let docs = state
        .document_service
        .list_summaries(
            params.q.as_deref(),
            params.status.as_deref(),
            params.file_type.as_deref(),
        )
        .await?;

    let payload = docs
        .into_iter()
        .map(|d| DocumentSummaryDto {
            id: d.id,
            file_name: d.file_name,
            file_path: d.file_path,
            file_type: d.file_type,
            status: d.status,
            last_error: d.last_error,
            page_count: d.page_count,
            chunk_count: d.chunk_count,
            created_at: d.created_at,
            updated_at: d.updated_at,
        })
        .collect();

    Ok(Json(payload))
}

pub async fn get_document(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<DocumentDetailDto>, ApiError> {
    let doc = state
        .document_service
        .get_document_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("Document not found"))?;

    let chunks = state.document_service.get_document_chunks(&id).await?;
    Ok(Json(DocumentDetailDto {
        id: doc.id,
        file_name: doc.file_name,
        file_path: doc.file_path,
        file_type: doc.file_type,
        status: doc.status,
        last_error: doc.last_error,
        page_count: doc.page_count,
        updated_at: doc.updated_at,
        chunks: chunks
            .into_iter()
            .map(|c| ChunkPreviewDto {
                chunk_index: c.chunk_index,
                section_label: c.section_label,
                heading: c.heading,
                content: c.content,
            })
            .collect(),
    }))
}

pub async fn upload_documents(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<UploadResponseDto>), ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    tokio::fs::create_dir_all(&watched_folder)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to access watched folder: {}", e)))?;

    let mut uploaded = Vec::new();
    let mut rejected = Vec::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(format!("Invalid multipart payload: {}", e)))?
    {
        let raw_name = match field.file_name() {
            Some(name) => name.to_string(),
            None => continue,
        };

        // Strip any directory components from uploaded filename to prevent path traversal.
        let safe_name = Path::new(&raw_name)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_default();

        if safe_name.is_empty() || !SupportedFormat::is_supported_path(Path::new(&safe_name)) {
            rejected.push(raw_name);
            continue;
        }

        let bytes = field
            .bytes()
            .await
            .map_err(|e| ApiError::bad_request(format!("Failed reading upload '{}': {}", safe_name, e)))?;

        let dest = watched_folder.join(&safe_name);
        tokio::fs::write(&dest, &bytes)
            .await
            .map_err(|e| ApiError::internal(format!("Failed saving '{}': {}", safe_name, e)))?;

        let doc_service = state.document_service.clone();
        tokio::spawn(async move {
            if let Err(e) = doc_service.ingest_document(&dest).await {
                warn!(path = ?dest, error = %e, "Uploaded document failed ingestion");
            }
        });

        uploaded.push(safe_name);
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(UploadResponseDto { uploaded, rejected }),
    ))
}

pub async fn retry_document(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<(StatusCode, Json<ActionAckDto>), ApiError> {
    let doc = state
        .document_service
        .get_document_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("Document not found"))?;

    let path = PathBuf::from(&doc.file_path);
    if !path.is_file() {
        return Err(ApiError::not_found(format!(
            "Source file no longer exists on disk: {}",
            doc.file_name
        )));
    }

    let doc_service = state.document_service.clone();
    let file_name = doc.file_name.clone();
    tokio::spawn(async move {
        if let Err(e) = doc_service.ingest_document(&path).await {
            warn!(path = ?path, error = %e, "Retry ingestion failed");
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(ActionAckDto {
            status: "processing",
            message: format!("Re-indexing started for '{}'", file_name),
        }),
    ))
}

pub async fn delete_document(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    Query(query): Query<DeleteDocumentQuery>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let doc = state
        .document_service
        .delete_document_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("Document not found"))?;

    if query.delete_file {
        let path = PathBuf::from(&doc.file_path);
        if path.is_file() {
            let _ = tokio::fs::remove_file(&path).await;
        }
    }

    Ok(Json(ActionAckDto {
        status: "deleted",
        message: format!("Removed '{}'", doc.file_name),
    }))
}

pub async fn clear_index(
    State(state): State<AppState>,
) -> Result<Json<ClearIndexResponseDto>, ApiError> {
    let deleted = state.document_service.clear_index().await?;
    Ok(Json(ClearIndexResponseDto {
        deleted_documents: deleted,
    }))
}

pub async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<SettingsResponseDto>, ApiError> {
    let settings = state.runtime.settings.read().await.clone();
    let (indexed, processing, failed) = state.document_service.count_by_status().await?;

    Ok(Json(SettingsResponseDto {
        watched_folder: settings.watched_folder.to_string_lossy().to_string(),
        completion_model: settings.completion_model,
        available_models: AVAILABLE_MODELS
            .iter()
            .map(|(id, label)| ModelOptionDto { id, label })
            .collect(),
        embedding_model: state.embedding_model_name.clone(),
        retrieval_top_k: settings.retrieval_top_k,
        indexed_count: indexed,
        processing_count: processing,
        failed_count: failed,
    }))
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<SettingsResponseDto>, ApiError> {
    {
        let mut settings = state.runtime.settings.write().await;
        if let Some(model) = req.completion_model {
            let trimmed = model.trim();
            if trimmed.is_empty() {
                return Err(ApiError::bad_request("completion_model must not be empty"));
            }
            settings.completion_model = trimmed.to_string();
        }
        if let Some(top_k) = req.retrieval_top_k {
            settings.retrieval_top_k = top_k.clamp(1, 15);
        }
        if let Err(e) = settings.save() {
            warn!(error = %e, "Failed to persist folio_settings.json");
        }
    }

    get_settings(State(state)).await
}

pub async fn change_watched_folder(
    State(state): State<AppState>,
    Json(req): Json<ChangeFolderRequest>,
) -> Result<Json<WorkspaceFolderResponseDto>, ApiError> {
    let trimmed = req.path.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("Folder path must not be empty"));
    }

    let new_dir = PathBuf::from(trimmed);
    if !new_dir.exists() {
        return Err(ApiError::bad_request(format!(
            "Folder does not exist: {}",
            trimmed
        )));
    }
    if !new_dir.is_dir() {
        return Err(ApiError::bad_request(format!(
            "Path is not a directory: {}",
            trimmed
        )));
    }

    state
        .runtime
        .start_or_switch_watcher(&new_dir, state.document_service.clone())
        .await?;

    {
        let mut settings = state.runtime.settings.write().await;
        settings.watched_folder = new_dir.clone();
        if let Err(e) = settings.save() {
            warn!(error = %e, "Failed to persist updated watched_folder");
        }
    }

    // Trigger asynchronous scan + reconciliation for the new folder.
    let scan_dir = new_dir.clone();
    let doc_service = state.document_service.clone();
    tokio::spawn(async move {
        let (ing, upd, mov, skip, rem, fail) = runtime::scan_and_reconcile(&scan_dir, &doc_service).await;
        info!(
            dir = ?scan_dir,
            ingested = ing,
            updated = upd,
            moved = mov,
            skipped = skip,
            removed = rem,
            failed = fail,
            "Completed folder switch scan"
        );
    });

    Ok(Json(WorkspaceFolderResponseDto {
        watched_folder: new_dir.to_string_lossy().to_string(),
        status: "scanning",
    }))
}

pub async fn open_watched_folder(
    State(state): State<AppState>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let dir = state.runtime.settings.read().await.watched_folder.clone();
    if !dir.exists() {
        return Err(ApiError::not_found("Watched folder does not exist"));
    }

    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }

    Ok(Json(ActionAckDto {
        status: "opened",
        message: format!("Opened {:?}", dir),
    }))
}
