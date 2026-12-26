use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::Response;
use axum::Json;
use futures_util::{stream, Stream};
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{info, warn};
use uuid::Uuid;

use crate::actions::backup::BackupManager;
use crate::actions::confirm::{AutoConfirmationHandler, ConfirmationHandler};
use crate::actions::doc_ops;
use crate::actions::guard::WorkspaceGuard;
use crate::actions::pdf_ops;
use crate::actions::templates;
use crate::actions::ActionService;
use crate::cache::{evaluate_budget, BudgetExceeded};
use crate::eval;
use crate::extractors::{extract_from_bytes, SupportedFormat};
use crate::repository::chunk_repository::RetrievedChunk;
use crate::runtime::{self, AVAILABLE_MODELS};
use crate::scheduler::{self, ReportSchedule};
use crate::services::chat_service::{ChatResponse, ChatStreamChunk, ConversationHistory, StreamCancelled};
use crate::services::document_service::normalize_path_str;
use crate::services::rag_service::RetrievalTuning;

use super::dto::*;
use super::errors::ApiError;
use super::jobs::{
    ApiConfirmationHandler, CancelOutcome, JobSnapshot, JobStore,
};
use super::AppState;

fn build_history(items: Vec<ChatMessageDto>) -> ConversationHistory {
    let mut history = ConversationHistory::new(8);
    let mut pending_user: Option<String> = None;
    for item in items {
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
    history
}

fn source_relative_path(watched_folder: &Path, absolute_path: &str) -> String {
    let root = normalize_path_str(watched_folder);
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let normalized = normalize_path_str(Path::new(absolute_path));
    normalized
        .strip_prefix(&prefix)
        .map(|s| s.to_string())
        .unwrap_or_else(|| absolute_path.to_string())
}

fn parse_page_number(section_label: Option<&str>) -> Option<i32> {
    let label = section_label?.trim();
    let digits: String = label
        .strip_prefix("Page ")?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<i32>().ok()
}

fn map_sources(
    watched_folder: &Path,
    sources: Vec<RetrievedChunk>,
    source_numbers: Vec<usize>,
) -> Vec<SourceDto> {
    let numbers_valid = source_numbers.len() == sources.len();
    sources
        .into_iter()
        .enumerate()
        .map(|(idx, s)| {
            let page_number = parse_page_number(s.section_label.as_deref());
            let source_number = if numbers_valid {
                source_numbers[idx]
            } else {
                idx + 1
            };
            SourceDto {
                document_id: s.document_id,
                chunk_id: s.chunk_id,
                file_path: source_relative_path(watched_folder, &s.file_path),
                file_name: s.file_name,
                file_type: s.file_type,
                chunk_index: s.chunk_index,
                section_label: s.section_label,
                heading: s.heading,
                content: s.content,
                similarity: s.vector_distance.map(|d| (1.0 - d).clamp(0.0, 1.0)),
                rrf_score: s.rrf_score,
                page_number,
                source_number,
            }
        })
        .collect()
}

fn map_chat_response(
    watched_folder: &Path,
    model_id: &str,
    resp: ChatResponse,
) -> ChatResponseDto {
    ChatResponseDto {
        answer: resp.answer,
        used_rag: resp.used_rag,
        effective_query: resp.effective_query,
        model: model_id.to_string(),
        sources: map_sources(watched_folder, resp.sources, resp.source_numbers),
        touched_paths: resp.touched_paths,
        input_tokens: resp.input_tokens,
        output_tokens: resp.output_tokens,
        cached: resp.cached,
        budget_warning: resp.budget_warning,
    }
}

fn stream_event_from_chunk(
    chunk: ChatStreamChunk,
    model_id: &str,
    watched_folder: &Path,
) -> ChatStreamEventDto {
    match chunk {
        ChatStreamChunk::Sources {
            used_rag,
            effective_query,
            sources,
            source_numbers,
        } => ChatStreamEventDto::Meta {
            model: model_id.to_string(),
            used_rag,
            effective_query,
            sources: map_sources(watched_folder, sources, source_numbers),
        },
        ChatStreamChunk::Text(text) => ChatStreamEventDto::Delta { text },
        ChatStreamChunk::Reset => ChatStreamEventDto::Reset,
    }
}

fn build_action_service(
    state: &AppState,
    watched_folder: &Path,
    confirmer: Arc<dyn ConfirmationHandler>,
) -> anyhow::Result<ActionService> {
    let guard = Arc::new(WorkspaceGuard::new(watched_folder)?);
    let backups = Arc::new(BackupManager::new(&guard, state.backup_max_operations)?);
    Ok(ActionService::new(
        guard,
        backups,
        confirmer,
        state.document_service.clone(),
        state.shell_timeout,
    ))
}

fn os_display_path(path: &Path) -> String {
    let raw = path.to_string_lossy().to_string();
    #[cfg(target_os = "windows")]
    {
        raw.strip_prefix(r"\\?\")
            .or_else(|| raw.strip_prefix("//?/"))
            .unwrap_or(&raw)
            .replace('/', "\\")
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw
    }
}

pub async fn health(State(state): State<AppState>) -> Result<Json<HealthResponse>, ApiError> {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();

    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();

    Ok(Json(HealthResponse {
        status: "ok",
        db: if db_ok { "connected" } else { "error" },
        watched_folder: os_display_path(&watched_folder),
        parser_version: state.parser_version,
    }))
}

/// Simple synchronous RAG-only chat endpoint (kept for lightweight REST / future NestJS callers).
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
    let history = build_history(req.history);

    let resp = match state
        .chat_service
        .answer_rag_only(
            message,
            &history,
            Some(completion_model),
            top_k,
            req.file_type.as_deref(),
            req.path_prefix.as_deref(),
            &model_id,
        )
        .await
    {
        Ok(resp) => resp,
        Err(e) if e.downcast_ref::<BudgetExceeded>().is_some() => {
            return Err(ApiError::too_many_requests(e.to_string()));
        }
        Err(e) => return Err(e.into()),
    };

    Ok(Json(map_chat_response(&settings.watched_folder, &model_id, resp)))
}

/// Streaming RAG-only chat over Server-Sent Events (`meta`, `delta`, `reset`, `done`, `error`, `cancelled`).
pub async fn chat_stream(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let message = req.message.trim().to_string();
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
    let history = build_history(req.history);
    let chat_service = state.chat_service.clone();
    let watched_folder = settings.watched_folder.clone();
    let file_type = req.file_type;
    let path_prefix = req.path_prefix;

    let (tx, rx) = mpsc::channel::<ChatStreamEventDto>(128);
    tokio::spawn(async move {
        let (mut chunk_tx, mut chunk_rx) = mpsc::channel::<ChatStreamChunk>(64);
        let mut answer = Box::pin(chat_service.answer_rag_only_stream(
            &message,
            &history,
            Some(completion_model),
            top_k,
            file_type.as_deref(),
            path_prefix.as_deref(),
            &model_id,
            &mut chunk_tx,
        ));

        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => {
                    // Client disconnected: dropping `answer` cancels the model stream immediately.
                    return;
                }
                Some(chunk) = chunk_rx.recv() => {
                    let evt = stream_event_from_chunk(chunk, &model_id, &watched_folder);
                    if tx.send(evt).await.is_err() {
                        // Client disconnected: dropping `answer` cancels the model stream.
                        return;
                    }
                }
                result = &mut answer => {
                    while let Ok(chunk) = chunk_rx.try_recv() {
                        let evt = stream_event_from_chunk(chunk, &model_id, &watched_folder);
                        if tx.send(evt).await.is_err() {
                            return;
                        }
                    }
                    let terminal = match result {
                        Ok(resp) => ChatStreamEventDto::Done {
                            response: map_chat_response(
                                &watched_folder,
                                &model_id,
                                resp,
                            ),
                        },
                        Err(e) if e.downcast_ref::<StreamCancelled>().is_some() => {
                            ChatStreamEventDto::Cancelled
                        }
                        Err(e) if e.downcast_ref::<BudgetExceeded>().is_some() => {
                            ChatStreamEventDto::Error {
                                error: e.to_string(),
                                code: Some("budget_exceeded"),
                            }
                        }
                        Err(e) => ChatStreamEventDto::Error {
                            error: e.to_string(),
                            code: None,
                        },
                    };
                    let _ = tx.send(terminal).await;
                    return;
                }
            }
        }
    });

    let event_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|event| {
            let data = serde_json::to_string(&event)
                .unwrap_or_else(|_| r#"{"type":"error","error":"stream serialization failed"}"#.to_string());
            let item = Ok::<_, Infallible>(Event::default().data(data));
            (item, rx)
        })
    });

    Ok(Sse::new(event_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

async fn wait_for_cancellation(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            // The job was removed; stop waiting without cancelling.
            std::future::pending::<()>().await;
        }
    }
}

/// Start an async tool-enabled chat job (supports PDF/doc editing with interactive user approval).
pub async fn start_chat_job(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<(StatusCode, Json<ChatJobStartDto>), ApiError> {
    let message = req.message.trim().to_string();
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

    let job_id = state.jobs.create_job().await;
    let mut cancel_rx = state
        .jobs
        .cancel_receiver(&job_id)
        .await
        .ok_or_else(|| ApiError::internal("Failed to initialize chat job cancellation"))?;
    let job_store = state.jobs.clone();
    let confirmer: Arc<dyn ConfirmationHandler> =
        Arc::new(ApiConfirmationHandler::new(job_id.clone(), job_store.clone()));

    let action_service = build_action_service(&state, &settings.watched_folder, confirmer)?
        .with_session_id(job_id.clone());
    let completion_model = state.gemini_provider.completion(&model_id).erase();
    let history = build_history(req.history);
    let chat_service = state.chat_service.clone();
    let file_type = req.file_type;
    let path_prefix = req.path_prefix;
    let task_job_id = job_id.clone();
    let watched_folder = settings.watched_folder.clone();

    tokio::spawn(async move {
        let (mut chunk_tx, mut chunk_rx) = mpsc::channel::<ChatStreamChunk>(64);
        let forward_store = job_store.clone();
        let forward_job_id = task_job_id.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(chunk) = chunk_rx.recv().await {
                match chunk {
                    ChatStreamChunk::Text(text) => {
                        forward_store.push_delta(&forward_job_id, text).await;
                    }
                    ChatStreamChunk::Reset => {
                        forward_store.reset_partial(&forward_job_id).await;
                    }
                    // Sources are surfaced in the final ChatResponseDto once citations are filtered.
                    ChatStreamChunk::Sources { .. } => {}
                }
            }
        });

        let result = {
            let mut answer = Box::pin(chat_service.answer_with_actions_stream(
                &message,
                &history,
                Some(completion_model),
                action_service,
                top_k,
                file_type.as_deref(),
                path_prefix.as_deref(),
                &model_id,
                &mut chunk_tx,
            ));
            tokio::select! {
                biased;
                _ = wait_for_cancellation(&mut cancel_rx) => None,
                result = &mut answer => Some(result),
            }
            // `answer` is dropped here, cancelling the in-flight model stream before
            // usage/cache accounting can run.
        };
        drop(chunk_tx);
        let _ = forwarder.await;

        match result {
            None => {
                info!(job_id = %task_job_id, "Chat job cancelled");
                job_store.set_cancelled(&task_job_id).await;
            }
            Some(Ok(resp)) => {
                let response = map_chat_response(
                    &watched_folder,
                    &model_id,
                    resp,
                );
                // If cancellation was requested as the answer completed, the
                // cancellation wins so /cancel's 200 response stays truthful.
                job_store.finish_done(&task_job_id, response).await;
            }
            Some(Err(e)) => {
                warn!(job_id = %task_job_id, error = %e, "Chat job failed");
                job_store.set_error(&task_job_id, e.to_string()).await;
            }
        }
    });

    Ok((StatusCode::ACCEPTED, Json(ChatJobStartDto { job_id })))
}

pub async fn get_chat_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ChatJobResponseDto>, ApiError> {
    state
        .jobs
        .get_job(&id)
        .await
        .map(Json)
        .ok_or_else(|| ApiError::not_found("Chat job not found"))
}

struct JobEventStream {
    job_id: String,
    store: JobStore,
    receiver: broadcast::Receiver<ChatJobEventEnvelope>,
    last_seq: u64,
    pending_snapshot: Option<JobSnapshot>,
    finished: bool,
}

impl JobEventStream {
    async fn next_envelope(&mut self) -> Option<ChatJobEventEnvelope> {
        loop {
            if let Some(snapshot) = self.pending_snapshot.take() {
                let seq = snapshot.seq;
                let terminal = matches!(snapshot.status, "done" | "error" | "cancelled");
                let envelope = snapshot.into_envelope();
                self.last_seq = seq;
                if terminal {
                    self.finished = true;
                }
                return Some(envelope);
            }
            if self.finished {
                return None;
            }
            match self.receiver.recv().await {
                Ok(envelope) => {
                    if envelope.seq <= self.last_seq {
                        continue;
                    }
                    self.last_seq = envelope.seq;
                    if matches!(
                        envelope.event,
                        ChatJobEventDto::Done { .. }
                            | ChatJobEventDto::Error { .. }
                            | ChatJobEventDto::Cancelled { .. }
                    ) {
                        self.finished = true;
                    }
                    return Some(envelope);
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(
                        job_id = %self.job_id,
                        skipped,
                        "Chat job event subscriber lagged; resyncing from snapshot"
                    );
                    // Re-snapshot under the store lock; dedup with `last_seq` skips
                    // any still-buffered events already folded into the snapshot.
                    match self.store.snapshot(&self.job_id).await {
                        Some(snapshot) => self.pending_snapshot = Some(snapshot),
                        None => return None,
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    if let Some(snapshot) = self.store.snapshot(&self.job_id).await {
                        if snapshot.seq > self.last_seq {
                            self.pending_snapshot = Some(snapshot);
                            continue;
                        }
                    }
                    return None;
                }
            }
        }
    }
}

/// Stream incremental job events (`snapshot`, `delta`, `reset`, `approval`, `running`, `done`,
/// `error`, `cancelled`) over SSE. Starts with a snapshot so reconnecting clients can resync.
pub async fn stream_chat_job_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let (receiver, snapshot) = state
        .jobs
        .subscribe(&id)
        .await
        .ok_or_else(|| ApiError::not_found("Chat job not found"))?;

    let stream_state = JobEventStream {
        job_id: id,
        store: state.jobs.clone(),
        receiver,
        last_seq: 0,
        pending_snapshot: Some(snapshot),
        finished: false,
    };

    let event_stream = stream::unfold(stream_state, |mut st| async move {
        st.next_envelope().await.map(|envelope| {
            let data = serde_json::to_string(&envelope).unwrap_or_else(|_| {
                r#"{"seq":0,"type":"error","error":"event serialization failed"}"#.to_string()
            });
            let item = Ok::<_, Infallible>(Event::default().data(data));
            (item, st)
        })
    });

    Ok(Sse::new(event_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

/// Request cancellation of a running or approval-waiting chat job.
pub async fn cancel_chat_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ActionAckDto>, ApiError> {
    match state.jobs.cancel_job(&id).await {
        CancelOutcome::Requested => Ok(Json(ActionAckDto {
            status: "cancelling",
            message: "Cancellation requested".to_string(),
        })),
        CancelOutcome::AlreadyRequested => Ok(Json(ActionAckDto {
            status: "cancelling",
            message: "Cancellation already requested".to_string(),
        })),
        CancelOutcome::AlreadyCancelled => Ok(Json(ActionAckDto {
            status: "cancelled",
            message: "Chat job already cancelled".to_string(),
        })),
        CancelOutcome::Finished => Err(ApiError::conflict("Chat job already finished")),
        CancelOutcome::NotFound => Err(ApiError::not_found("Chat job not found")),
    }
}

pub async fn decide_approval(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ApprovalDecisionRequest>,
) -> Result<Json<ActionAckDto>, ApiError> {
    if state.jobs.resolve_approval(&id, req.approve).await {
        Ok(Json(ActionAckDto {
            status: if req.approve { "approved" } else { "rejected" },
            message: if req.approve {
                "Action approved".to_string()
            } else {
                "Action rejected".to_string()
            },
        }))
    } else {
        Err(ApiError::not_found(
            "Approval request not found or already resolved",
        ))
    }
}

pub async fn list_backups(
    State(state): State<AppState>,
) -> Result<Json<Vec<BackupItemDto>>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let guard = WorkspaceGuard::new(&watched_folder)?;
    let backups = BackupManager::new(&guard, state.backup_max_operations)?;
    let items = backups
        .list_backups()?
        .into_iter()
        .map(|m| BackupItemDto {
            operation_id: m.operation_id,
            timestamp: m.timestamp,
            tool: m.tool,
            summary: m.summary,
            session_id: m.session_id,
        })
        .collect();
    Ok(Json(items))
}

pub async fn undo_last_action(
    State(state): State<AppState>,
) -> Result<Json<UndoResponseDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let confirmer: Arc<dyn ConfirmationHandler> =
        Arc::new(crate::actions::confirm::CliConfirmationHandler);
    let action_service = build_action_service(&state, &watched_folder, confirmer)?;

    match action_service.undo_last().await? {
        Some(res) => Ok(Json(UndoResponseDto {
            status: "undone",
            operation_id: Some(res.operation_id),
            summary: Some(res.summary),
            restored_count: res.restored_paths.len(),
            removed_count: res.removed_created_paths.len(),
        })),
        None => Ok(Json(UndoResponseDto {
            status: "empty",
            operation_id: None,
            summary: None,
            restored_count: 0,
            removed_count: 0,
        })),
    }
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

        if let Err(e) = state.ingestion_queue.enqueue(&dest, None, None).await {
            warn!(path = ?dest, error = %e, "Failed to enqueue uploaded document");
            return Err(super::routes_ingest::map_enqueue_error_with_context(
                &format!(
                    "Saved '{}' to the workspace but failed to queue it for indexing",
                    safe_name
                ),
                e,
            ));
        }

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

    let file_name = doc.file_name.clone();
    if let Err(e) = state.ingestion_queue.enqueue(&path, None, None).await {
        warn!(path = ?path, error = %e, "Failed to enqueue retry ingestion");
        return Err(super::routes_ingest::map_enqueue_error_with_context(
            &format!("Failed to queue re-indexing for '{}'", file_name),
            e,
        ));
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(ActionAckDto {
            status: "processing",
            message: format!("Re-indexing queued for '{}'", file_name),
        }),
    ))
}

pub async fn delete_document(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    Query(query): Query<DeleteDocumentQuery>,
) -> Result<Json<DeleteDocumentResponseDto>, ApiError> {
    let (doc, pruned_cache) = state
        .document_service
        .delete_document_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("Document not found"))?;

    let mut deleted_file = false;
    if query.delete_file {
        let path = PathBuf::from(&doc.file_path);
        if path.is_file() {
            if tokio::fs::remove_file(&path).await.is_ok() {
                deleted_file = true;
            }
        }
    }

    Ok(Json(DeleteDocumentResponseDto {
        status: "deleted",
        message: format!(
            "Removed '{}' (chunks, embeddings & {} cached vector(s){})",
            doc.file_name,
            pruned_cache,
            if deleted_file { " + disk file" } else { "" }
        ),
        deleted_file,
        pruned_embedding_cache: pruned_cache,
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
        watched_folder: os_display_path(&settings.watched_folder),
        completion_model: settings.completion_model,
        available_models: AVAILABLE_MODELS
            .iter()
            .map(|(id, label)| ModelOptionDto { id, label })
            .collect(),
        embedding_model: state.embedding_model_name.clone(),
        retrieval_top_k: settings.retrieval_top_k,
        auto_index: settings.auto_index,
        response_cache_enabled: settings.response_cache_enabled,
        query_expansion_enabled: settings.query_expansion_enabled,
        rerank_enabled: settings.rerank_enabled,
        rrf_k: settings.rrf_k,
        max_chunks_per_doc: settings.max_chunks_per_doc,
        daily_token_budget: settings.daily_token_budget,
        monthly_cost_budget_usd: settings.monthly_cost_budget_usd,
        budget_warn_ratio: settings.budget_warn_ratio,
        budget_enforcement: settings.budget_enforcement.clone(),
        parser_version: state.parser_version,
        indexed_count: indexed,
        processing_count: processing,
        failed_count: failed,
    }))
}

/// Snapshot of the settings that affect retrieval/response cache contents.
/// Budget, model, top_k, cache-toggle and auto-index edits are already part of
/// cache keys (or don't affect cached answers), so they must not invalidate.
#[derive(Debug, Clone, Copy)]
struct TuningFingerprint {
    query_expansion_enabled: bool,
    rerank_enabled: bool,
    rrf_k: f64,
    max_chunks_per_doc: usize,
}

impl TuningFingerprint {
    fn from_settings(settings: &crate::runtime::RuntimeSettings) -> Self {
        Self {
            query_expansion_enabled: settings.query_expansion_enabled,
            rerank_enabled: settings.rerank_enabled,
            rrf_k: settings.rrf_k,
            max_chunks_per_doc: settings.max_chunks_per_doc,
        }
    }

    fn differs(&self, other: &Self) -> bool {
        self.query_expansion_enabled != other.query_expansion_enabled
            || self.rerank_enabled != other.rerank_enabled
            || (self.rrf_k - other.rrf_k).abs() > f64::EPSILON
            || self.max_chunks_per_doc != other.max_chunks_per_doc
    }
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<SettingsResponseDto>, ApiError> {
    {
        let mut settings = state.runtime.settings.write().await;
        let prior_tuning = TuningFingerprint::from_settings(&settings);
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
        if let Some(auto_index) = req.auto_index {
            settings.auto_index = auto_index;
            state.runtime.set_auto_index(auto_index);
        }
        if let Some(enabled) = req.response_cache_enabled {
            settings.response_cache_enabled = enabled;
        }
        if let Some(enabled) = req.query_expansion_enabled {
            settings.query_expansion_enabled = enabled;
        }
        if let Some(enabled) = req.rerank_enabled {
            settings.rerank_enabled = enabled;
        }
        if let Some(rrf_k) = req.rrf_k {
            if rrf_k.is_finite() {
                settings.rrf_k = rrf_k.clamp(1.0, 1000.0);
            }
        }
        if let Some(max_per_doc) = req.max_chunks_per_doc {
            settings.max_chunks_per_doc = max_per_doc.clamp(1, 10);
        }
        if let Some(budget) = req.daily_token_budget {
            settings.daily_token_budget = budget;
        }
        if let Some(monthly) = req.monthly_cost_budget_usd {
            if monthly.is_finite() {
                settings.monthly_cost_budget_usd = monthly.max(0.0);
            }
        }
        if let Some(ratio) = req.budget_warn_ratio {
            if ratio.is_finite() {
                settings.budget_warn_ratio = ratio.clamp(0.1, 1.0);
            }
        }
        if let Some(enforcement) = req.budget_enforcement {
            let normalized = enforcement.trim().to_ascii_lowercase();
            if normalized == "warn" || normalized == "block" {
                settings.budget_enforcement = normalized;
            }
        }
        state.rag_service.update_tuning(RetrievalTuning {
            query_expansion_enabled: settings.query_expansion_enabled,
            rerank_enabled: settings.rerank_enabled,
            rrf_k: settings.rrf_k,
            max_chunks_per_doc: settings.max_chunks_per_doc,
        });
        // Only invalidate retrieval/response caches when retrieval tuning actually
        // changed. Budget, cache-toggle, model, top_k and auto-index edits are
        // already part of cache keys (or don't affect cached content).
        let tuning_changed = prior_tuning.differs(&TuningFingerprint::from_settings(&settings));
        if tuning_changed {
            state.rag_service.cache().invalidate_retrieval();
        }
        if let Err(e) = settings.save() {
            warn!(error = %e, "Failed to persist folio_settings.json");
        }
    }

    get_settings(State(state)).await
}

/// Inspect a candidate folder without changing state, touching the DB, or embedding anything.
pub async fn preview_workspace_folder(
    Json(req): Json<ChangeFolderRequest>,
) -> Result<Json<runtime::FolderPreview>, ApiError> {
    let trimmed = req.path.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("Folder path must not be empty"));
    }
    let dir = PathBuf::from(trimmed);
    let preview = tokio::task::spawn_blocking(move || runtime::preview_folder(&dir))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(preview))
}

/// Switch watched folder WITHOUT auto-indexing. Returns a fast preview so the UI
/// can ask the user whether to index everything, browse/edit only, or pick specific files.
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

    // Pause automatic indexing until the user explicitly confirms!
    state.runtime.set_auto_index(false);
    // Cancel in-flight ingestion and fail queued/running jobs from the old
    // workspace before stale documents are purged below.
    match state.ingestion_queue.switch_workspace(&new_dir).await {
        Ok(cancelled) if cancelled > 0 => {
            warn!(cancelled, dir = ?new_dir, "Failed ingestion jobs queued for previous workspace");
        }
        Ok(_) => {}
        Err(e) => {
            warn!(error = %format!("{e:#}"), "Failed to clean up ingestion jobs while switching workspace");
        }
    }
    state
        .runtime
        .start_or_switch_watcher(&new_dir, state.document_service.clone())
        .await?;

    {
        let mut settings = state.runtime.settings.write().await;
        settings.watched_folder = new_dir.clone();
        settings.auto_index = false;
        if let Err(e) = settings.save() {
            warn!(error = %e, "Failed to persist updated watched_folder");
        }
    }

    // Isolate retrieval to the active workspace by removing stale documents
    // indexed from a previously watched folder.
    let purged_stale = state
        .document_service
        .purge_documents_outside(&new_dir)
        .await
        .unwrap_or_else(|e| {
            warn!(error = %e, "Failed to purge stale workspace documents");
            0
        });

    // Always start a fresh cache epoch on workspace switch, even if no stale
    // documents needed purging, so answers never leak across folders.
    state.rag_service.cache().invalidate_retrieval();

    let preview_dir = new_dir.clone();
    let preview = tokio::task::spawn_blocking(move || runtime::preview_folder(&preview_dir))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(Json(WorkspaceFolderResponseDto {
        watched_folder: os_display_path(&new_dir),
        status: "awaiting_consent",
        auto_index: false,
        preview,
        purged_stale,
    }))
}

/// List supported files on disk in the active watched folder with DB indexing status.
pub async fn list_workspace_files(
    State(state): State<AppState>,
) -> Result<Json<Vec<WorkspaceFileEntryDto>>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let disk_files = tokio::task::spawn_blocking(move || runtime::list_supported_files(&watched_folder, 500))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let db_docs = state
        .document_service
        .list_summaries(None, None, None)
        .await?;
    let mut db_map = std::collections::HashMap::with_capacity(db_docs.len());
    for doc in db_docs {
        db_map.insert(normalize_path_str(Path::new(&doc.file_path)), doc);
    }

    let entries = disk_files
        .into_iter()
        .map(|f| {
            let norm = normalize_path_str(Path::new(&f.full_path));
            let matched = db_map.get(&norm);
            WorkspaceFileEntryDto {
                relative_path: f.relative_path,
                file_name: f.file_name,
                file_type: f.file_type,
                size_bytes: f.size_bytes,
                indexed: matched.is_some_and(|d| d.status == "indexed"),
                status: matched.map(|d| d.status.clone()),
                document_id: matched.map(|d| d.id),
            }
        })
        .collect();

    Ok(Json(entries))
}

/// Apply the user's explicit indexing choice: index all, index only selected paths, or stay browse-only.
pub async fn apply_index_consent(
    State(state): State<AppState>,
    Json(req): Json<IndexConsentRequest>,
) -> Result<(StatusCode, Json<ActionAckDto>), ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let mode = req.mode.trim().to_ascii_lowercase();

    match mode.as_str() {
        "all" => {
            state.runtime.set_auto_index(true);
            {
                let mut s = state.runtime.settings.write().await;
                s.auto_index = true;
                let _ = s.save();
            }
            let scan_dir = watched_folder.clone();
            let doc_service = state.document_service.clone();
            tokio::spawn(async move {
                let (ing, upd, mov, skip, rem, fail) =
                    runtime::scan_and_reconcile(&scan_dir, &doc_service).await;
                info!(
                    dir = ?scan_dir,
                    ingested = ing,
                    updated = upd,
                    moved = mov,
                    skipped = skip,
                    removed = rem,
                    failed = fail,
                    "Completed user-approved full folder index"
                );
            });
            Ok((
                StatusCode::ACCEPTED,
                Json(ActionAckDto {
                    status: "indexing",
                    message: "Indexing & embedding started for all supported files.".to_string(),
                }),
            ))
        }
        "selected" => {
            if req.paths.is_empty() {
                return Err(ApiError::bad_request("Provide at least one path to index"));
            }
            let guard = WorkspaceGuard::new(&watched_folder)?;
            let mut resolved_targets = Vec::with_capacity(req.paths.len());
            let mut seen = std::collections::HashSet::with_capacity(req.paths.len());
            for p in &req.paths {
                let r = guard
                    .resolve_safe(p, false)
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
                if !r.is_file() {
                    return Err(ApiError::bad_request(format!(
                        "Selected path is not an existing regular file: {}",
                        p
                    )));
                }
                if !SupportedFormat::is_supported_path(&r) {
                    return Err(ApiError::bad_request(format!(
                        "Selected path is not a supported document type for indexing: {}",
                        p
                    )));
                }
                if seen.insert(normalize_path_str(&r)) {
                    resolved_targets.push(r);
                }
            }
            if resolved_targets.is_empty() {
                return Err(ApiError::bad_request(
                    "Provide at least one supported file to index",
                ));
            }
            let total = resolved_targets.len();
            let mut queued = 0usize;
            let mut failed = 0usize;
            let mut first_error: Option<anyhow::Error> = None;
            for target in &resolved_targets {
                match state.ingestion_queue.enqueue(target, None, None).await {
                    Ok(_) => queued += 1,
                    Err(e) => {
                        warn!(path = ?target, error = %e, "Failed to enqueue selected file");
                        failed += 1;
                        if first_error.is_none() {
                            first_error = Some(e);
                        }
                    }
                }
            }
            if let Some(e) = first_error {
                return Err(super::routes_ingest::map_enqueue_error_with_context(
                    &format!(
                        "Queued {} of {} selected file(s); {} failed to queue",
                        queued, total, failed
                    ),
                    e,
                ));
            }
            Ok((
                StatusCode::ACCEPTED,
                Json(ActionAckDto {
                    status: "indexing",
                    message: format!("Queued {} selected file(s) for indexing.", total),
                }),
            ))
        }
        "off" => {
            state.runtime.set_auto_index(false);
            {
                let mut s = state.runtime.settings.write().await;
                s.auto_index = false;
                let _ = s.save();
            }
            Ok((
                StatusCode::OK,
                Json(ActionAckDto {
                    status: "off",
                    message: "Auto-indexing disabled. Folio can still browse & edit files on demand."
                        .to_string(),
                }),
            ))
        }
        other => Err(ApiError::bad_request(format!(
            "Invalid mode '{}'. Use 'all', 'selected', or 'off'.",
            other
        ))),
    }
}

fn is_editable_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        "txt" | "md" | "markdown" | "html" | "htm" | "csv" | "json" | "yaml" | "yml" | "toml" | "xml" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "css" | "sql"
    )
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" | "md" | "markdown" | "csv" | "json" | "yaml" | "yml" | "toml" | "xml" | "css" => {
            "text/plain; charset=utf-8"
        }
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "eml" | "msg" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serve raw bytes of a sandboxed workspace file (used for inline PDF iframe preview).
pub async fn serve_workspace_file(
    State(state): State<AppState>,
    Query(query): Query<WorkspacePathQuery>,
) -> Result<Response, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let guard = WorkspaceGuard::new(&watched_folder)?;
    let resolved = guard
        .resolve_safe(&query.path, false)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    if !resolved.is_file() {
        return Err(ApiError::not_found("File not found"));
    }

    let bytes = tokio::fs::read(&resolved)
        .await
        .map_err(|e| ApiError::internal(format!("Failed reading file: {}", e)))?;

    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_ext(&ext))
        .header(header::CONTENT_DISPOSITION, "inline")
        .body(Body::from(bytes))
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(response)
}

/// Return structured content preview + editable raw text for the side-by-side Document Panel.
pub async fn get_workspace_content(
    State(state): State<AppState>,
    Query(query): Query<WorkspacePathQuery>,
) -> Result<Json<WorkspaceContentDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let guard = WorkspaceGuard::new(&watched_folder)?;
    let resolved = guard
        .resolve_safe(&query.path, false)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    if !resolved.is_file() {
        return Err(ApiError::not_found("File not found"));
    }

    let rel = guard.relative_display(&resolved);
    let file_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let size_bytes = tokio::fs::metadata(&resolved)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let editable = is_editable_text_ext(&ext) && size_bytes <= 2 * 1024 * 1024;
    let file_type = SupportedFormat::from_path(&resolved).map(|f| f.as_str().to_string());

    let bytes = tokio::fs::read(&resolved)
        .await
        .map_err(|e| ApiError::internal(format!("Failed reading file: {}", e)))?;

    let raw_text = if editable {
        Some(String::from_utf8_lossy(&bytes).to_string())
    } else {
        None
    };

    let fmt = SupportedFormat::from_path(&resolved);
    let (extracted_markdown, page_count, pdf_title, pdf_author) =
        tokio::task::spawn_blocking(move || {
            let mut md = None;
            let mut pages = None;
            let mut p_title = None;
            let mut p_author = None;

            if let Some(f) = fmt {
                if let Ok(doc) = extract_from_bytes(f, &bytes) {
                    if matches!(f, SupportedFormat::Pdf | SupportedFormat::Pptx | SupportedFormat::Xlsx) {
                        pages = Some(doc.sections.len());
                    }
                    md = Some(doc_ops::extracted_to_markdown(&doc));
                }
            }
            if fmt == Some(SupportedFormat::Pdf) {
                if let Ok(info) = pdf_ops::inspect_pdf(&resolved) {
                    pages = Some(info.page_count);
                    p_title = info.title;
                    p_author = info.author;
                }
            }
            (md, pages, p_title, p_author)
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(Json(WorkspaceContentDto {
        path: rel,
        file_name,
        file_type,
        editable,
        size_bytes,
        raw_text,
        extracted_markdown,
        page_count,
        pdf_title,
        pdf_author,
    }))
}

/// Save direct edits made by the user in the side-by-side Document Panel (creates a backup snapshot!).
pub async fn save_workspace_content(
    State(state): State<AppState>,
    Json(req): Json<SaveWorkspaceContentRequest>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let guard = WorkspaceGuard::new(&watched_folder)?;
    let resolved = guard
        .resolve_safe(&req.path, false)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let rel = guard.relative_display(&resolved);

    let backups = BackupManager::new(&guard, state.backup_max_operations)?;
    let mut op = backups.begin_operation("panel_edit", &format!("Edit '{}'", rel))?;
    if resolved.is_file() {
        op.snapshot_file(&resolved, false)?;
    } else {
        op.record_created_file(&resolved);
    }

    if let Err(e) = pdf_ops::atomic_write_bytes(&resolved, req.content.as_bytes()) {
        op.abort();
        return Err(ApiError::internal(e.to_string()));
    }
    let op_id = op.finalize()?;

    // Re-index if auto_index is enabled OR if the document is already indexed.
    let should_reindex = if SupportedFormat::is_supported_path(&resolved) {
        if state.runtime.is_auto_index_enabled() {
            true
        } else {
            let norm = normalize_path_str(&resolved);
            state
                .document_service
                .list_summaries(None, None, None)
                .await
                .map(|docs| docs.iter().any(|d| normalize_path_str(Path::new(&d.file_path)) == norm))
                .unwrap_or(false)
        }
    } else {
        false
    };

    if should_reindex {
        if let Err(e) = state.ingestion_queue.enqueue(&resolved, None, None).await {
            warn!(path = ?resolved, error = %e, "Failed to enqueue re-indexing after panel save");
            return Err(super::routes_ingest::map_enqueue_error_with_context(
                &format!(
                    "Saved '{}' (backup op: {}) but failed to queue re-indexing",
                    rel, op_id
                ),
                e,
            ));
        }
    }

    Ok(Json(ActionAckDto {
        status: "saved",
        message: format!("Saved '{}' (backup op: {})", rel, op_id),
    }))
}

/// Run the RAG evaluation benchmark from Settings UI (persisted for history/tuning).
pub async fn run_rag_eval(
    State(state): State<AppState>,
    Json(req): Json<RunEvalRequest>,
) -> Result<Json<EvalSummaryDto>, ApiError> {
    let settings = state.runtime.settings.read().await.clone();
    let default_k = settings.retrieval_top_k as usize;
    let k = req.top_k.unwrap_or(default_k).clamp(1, 15);
    let dataset_name = if req.cases.is_some() {
        "inline".to_string()
    } else {
        req.dataset_path
            .clone()
            .unwrap_or_else(|| "eval/sample_dataset.json".to_string())
    };

    let summary = if let Some(cases) = req.cases {
        if cases.is_empty() {
            return Err(ApiError::bad_request("Provide at least one eval case"));
        }
        let mut results = Vec::with_capacity(cases.len());
        for case in &cases {
            let chunks = state
                .rag_service
                .retrieve(&case.query, k as i64, case.file_type.as_deref(), None)
                .await?;
            let files: Vec<String> = chunks.into_iter().map(|c| c.file_name).collect();
            results.push(eval::score_case(&case.query, &case.expected_files, &files, k));
        }
        eval::summarize_eval(results, k)
    } else {
        let path_str = req
            .dataset_path
            .as_deref()
            .unwrap_or("eval/sample_dataset.json");
        eval::run_eval_file(&state.rag_service, Path::new(path_str), k).await?
    };

    let feedback = tuning_feedback(&summary, &settings);
    let run_id = Uuid::new_v4();
    let now = chrono::Utc::now();
    let cases_json = serde_json::to_value(
        summary
            .cases
            .iter()
            .map(|c| {
                serde_json::json!({
                    "query": c.query,
                    "hit": c.hit,
                    "recall": c.recall,
                    "reciprocal_rank": c.reciprocal_rank,
                    "ndcg": c.ndcg,
                    "retrieved_files": c.retrieved_files,
                })
            })
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| serde_json::json!([]));
    let config_json = serde_json::json!({
        "query_expansion_enabled": settings.query_expansion_enabled,
        "rerank_enabled": settings.rerank_enabled,
        "rrf_k": settings.rrf_k,
        "max_chunks_per_doc": settings.max_chunks_per_doc,
        "retrieval_top_k": settings.retrieval_top_k,
        "feedback": feedback,
    });
    if let Err(e) = sqlx::query(
        "INSERT INTO eval_runs
         (id, dataset_name, k, total_cases, hit_rate, mean_recall, mrr, mean_ndcg, cases, config, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(run_id)
    .bind(&dataset_name)
    .bind(summary.k as i32)
    .bind(summary.total_cases as i32)
    .bind(summary.hit_rate)
    .bind(summary.mean_recall)
    .bind(summary.mrr)
    .bind(summary.mean_ndcg)
    .bind(cases_json)
    .bind(config_json)
    .bind(now)
    .execute(&state.pool)
    .await
    {
        warn!(error = %e, "Failed to persist eval run");
    }

    Ok(Json(EvalSummaryDto {
        id: Some(run_id),
        dataset_name: Some(dataset_name),
        created_at: Some(now),
        total_cases: summary.total_cases,
        k: summary.k,
        hit_rate: summary.hit_rate,
        mean_recall: summary.mean_recall,
        mrr: summary.mrr,
        mean_ndcg: summary.mean_ndcg,
        cases: summary
            .cases
            .into_iter()
            .map(|c| EvalCaseResultDto {
                query: c.query,
                hit: c.hit,
                recall: c.recall,
                reciprocal_rank: c.reciprocal_rank,
                ndcg: c.ndcg,
                retrieved_files: c.retrieved_files,
            })
            .collect(),
        feedback,
    }))
}

fn tuning_feedback(summary: &eval::EvalSummary, settings: &crate::runtime::RuntimeSettings) -> Vec<String> {
    let mut tips = Vec::new();
    if summary.total_cases == 0 {
        tips.push("Dataset had no cases; add queries with expected file names.".to_string());
    }
    if summary.hit_rate < 0.8 {
        if !settings.query_expansion_enabled {
            tips.push("Hit rate below 80%: enable query expansion to broaden keyword recall.".to_string());
        }
        if !settings.rerank_enabled {
            tips.push("Hit rate below 80%: enable semantic reranking to promote chunks with closer embedding similarity.".to_string());
        }
        if settings.retrieval_top_k < 8 {
            tips.push(format!(
                "Hit rate below 80%: consider raising retrieval_top_k from {} to 8.",
                settings.retrieval_top_k
            ));
        }
    }
    if summary.mean_ndcg < 0.75 && settings.max_chunks_per_doc > 1 {
        tips.push("nDCG below 0.75: try max_chunks_per_doc = 1 to diversify results across documents.".to_string());
    }
    if summary.hit_rate >= 0.9 && summary.mean_ndcg >= 0.8 {
        tips.push("Strong retrieval quality ? keep the current tuning.".to_string());
    }
    if tips.is_empty() {
        tips.push("No obvious tuning gaps; inspect missed queries for missing or misnamed files.".to_string());
    }
    tips
}

pub async fn list_eval_runs(
    State(state): State<AppState>,
) -> Result<Json<Vec<EvalRunDto>>, ApiError> {
    #[derive(sqlx::FromRow)]
    struct EvalRunRow {
        id: Uuid,
        dataset_name: String,
        k: i32,
        total_cases: i32,
        hit_rate: f64,
        mean_recall: f64,
        mrr: f64,
        mean_ndcg: f64,
        config: serde_json::Value,
        created_at: chrono::DateTime<chrono::Utc>,
    }
    let rows = sqlx::query_as::<_, EvalRunRow>(
        "SELECT id, dataset_name, k, total_cases, hit_rate, mean_recall, mrr, mean_ndcg, config, created_at
         FROM eval_runs ORDER BY created_at DESC LIMIT 50",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| EvalRunDto {
                id: r.id,
                dataset_name: r.dataset_name,
                k: r.k,
                total_cases: r.total_cases,
                hit_rate: r.hit_rate,
                mean_recall: r.mean_recall,
                mrr: r.mrr,
                mean_ndcg: r.mean_ndcg,
                config: r.config,
                created_at: r.created_at,
            })
            .collect(),
    ))
}

pub async fn list_eval_datasets() -> Result<Json<Vec<EvalDatasetDto>>, ApiError> {
    let mut datasets = Vec::new();
    let dir = Path::new("eval");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let raw = std::fs::read_to_string(&path).unwrap_or_default();
            let case_count = serde_json::from_str::<Vec<eval::EvalCase>>(&raw)
                .map(|v| v.len())
                .unwrap_or(0);
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("dataset")
                .to_string();
            datasets.push(EvalDatasetDto {
                name,
                path: path.to_string_lossy().replace('\\', "/"),
                case_count,
            });
        }
    }
    datasets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(datasets))
}

pub async fn get_cache_stats(
    State(state): State<AppState>,
) -> Result<Json<CacheStatsDto>, ApiError> {
    let stats = state.rag_service.cache().stats().await;
    Ok(Json(CacheStatsDto {
        cache_backend: stats.cache_backend,
        persisted_response_entries: stats.persisted_response_entries,
        query_entries: stats.query_entries,
        retrieval_entries: stats.retrieval_entries,
        response_entries: stats.response_entries,
        response_hits: stats.response_hits,
        response_misses: stats.response_misses,
        response_hit_rate: stats.response_hit_rate,
        total_input_tokens: stats.total_input_tokens,
        total_output_tokens: stats.total_output_tokens,
        saved_input_tokens: stats.saved_input_tokens,
        saved_output_tokens: stats.saved_output_tokens,
        corpus_version: stats.corpus_version,
    }))
}

pub async fn clear_cache(
    State(state): State<AppState>,
) -> Result<Json<CacheStatsDto>, ApiError> {
    state.rag_service.cache().clear_all().await;
    get_cache_stats(State(state)).await
}

pub async fn get_usage_summary(
    State(state): State<AppState>,
) -> Result<Json<UsageSummaryDto>, ApiError> {
    let settings = state.runtime.settings.read().await.clone();
    let cache = state.rag_service.cache();
    let summary = cache.usage_summary().await;
    let today_tokens = summary
        .today_input_tokens
        .saturating_add(summary.today_output_tokens);
    let budget = evaluate_budget(
        settings.daily_token_budget,
        settings.monthly_cost_budget_usd,
        settings.budget_warn_ratio,
        &settings.budget_enforcement,
        today_tokens,
        summary.month_cost_usd,
    );
    Ok(Json(UsageSummaryDto {
        today_input_tokens: summary.today_input_tokens,
        today_output_tokens: summary.today_output_tokens,
        today_total_tokens: today_tokens,
        today_requests: summary.today_requests,
        month_cost_usd: summary.month_cost_usd,
        month_requests: summary.month_requests,
        total_requests: summary.total_requests,
        cached_requests: summary.cached_requests,
        cached_input_tokens_saved: summary.cached_input_tokens_saved,
        cached_output_tokens_saved: summary.cached_output_tokens_saved,
        daily_token_budget: settings.daily_token_budget,
        monthly_cost_budget_usd: settings.monthly_cost_budget_usd,
        budget_warn_ratio: settings.budget_warn_ratio,
        budget_enforcement: settings.budget_enforcement,
        budget_state: budget.state,
        budget_blocked: budget.blocked,
        budget_message: budget.message,
        daily_remaining_tokens: budget.daily_remaining_tokens,
        monthly_remaining_usd: budget.monthly_remaining_usd,
        cache_backend: cache.cache_backend(),
    }))
}

pub async fn list_usage_events(
    State(state): State<AppState>,
    Query(query): Query<UsageEventsQuery>,
) -> Result<Json<Vec<UsageEventDto>>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let events = state.rag_service.cache().list_usage_events(limit).await;
    Ok(Json(
        events
            .into_iter()
            .map(|e| UsageEventDto {
                id: e.id,
                mode: e.mode,
                model: e.model,
                input_tokens: e.input_tokens,
                output_tokens: e.output_tokens,
                estimated_cost_usd: e.estimated_cost_usd,
                cached: e.cached,
                created_at: e.created_at,
            })
            .collect(),
    ))
}

pub async fn reset_usage_counters(
    State(state): State<AppState>,
) -> Result<Json<ActionAckDto>, ApiError> {
    state.rag_service.cache().reset_usage().await?;
    Ok(Json(ActionAckDto {
        status: "ok",
        message: "Usage history and counters reset.".to_string(),
    }))
}

pub async fn workspace_status(
    State(state): State<AppState>,
) -> Result<Json<WorkspaceStatusDto>, ApiError> {
    let settings = state.runtime.settings.read().await.clone();
    let (inside, outside) = state
        .document_service
        .count_documents_outside(&settings.watched_folder)
        .await?;
    Ok(Json(WorkspaceStatusDto {
        watched_folder: os_display_path(&settings.watched_folder),
        auto_index: settings.auto_index,
        indexed_in_workspace: inside,
        stale_outside_workspace: outside,
    }))
}

pub async fn cleanup_workspace(
    State(state): State<AppState>,
) -> Result<Json<CleanupResponseDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let purged = state
        .document_service
        .purge_documents_outside(&watched_folder)
        .await?;
    Ok(Json(CleanupResponseDto {
        purged,
        message: format!("Removed {} stale document(s) outside the active workspace.", purged),
    }))
}

pub async fn list_action_templates() -> Json<Vec<TemplateDto>> {
    Json(
        templates::list_templates()
            .iter()
            .map(|t| TemplateDto {
                id: t.id,
                name: t.name,
                description: t.description,
                default_extension: t.default_extension,
                placeholders: t.placeholders.to_vec(),
            })
            .collect(),
    )
}

pub async fn apply_action_template(
    State(state): State<AppState>,
    Json(req): Json<ApplyTemplateRequest>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let confirmer: Arc<dyn ConfirmationHandler> = Arc::new(AutoConfirmationHandler);
    let actions = build_action_service(&state, &watched_folder, confirmer)?
        .with_session_id("ui-manual");
    if req.path.trim().is_empty() || req.title.trim().is_empty() {
        return Err(ApiError::bad_request("path and title are required"));
    }
    let msg = actions
        .create_from_template(
            &req.template_id,
            &req.path,
            &req.title,
            req.date.as_deref().unwrap_or(""),
            req.attendees.as_deref().unwrap_or(""),
            req.context.as_deref().unwrap_or(""),
        )
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(ActionAckDto {
        status: "created",
        message: msg,
    }))
}

pub async fn apply_batch_patch(
    State(state): State<AppState>,
    Json(req): Json<BatchPatchRequest>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let confirmer: Arc<dyn ConfirmationHandler> = Arc::new(AutoConfirmationHandler);
    let actions = build_action_service(&state, &watched_folder, confirmer)?
        .with_session_id("ui-manual");
    let msg = actions
        .batch_patch(req.edits)
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(ActionAckDto {
        status: "applied",
        message: msg,
    }))
}

pub async fn list_report_schedules(
    State(state): State<AppState>,
) -> Result<Json<Vec<ReportSchedule>>, ApiError> {
    Ok(Json(scheduler::list_schedules(&state.pool).await?))
}

pub async fn create_report_schedule(
    State(state): State<AppState>,
    Json(req): Json<CreateScheduleRequest>,
) -> Result<Json<ReportSchedule>, ApiError> {
    if req.name.trim().is_empty() || req.prompt.trim().is_empty() || req.output_path.trim().is_empty() {
        return Err(ApiError::bad_request("name, prompt, and output_path are required"));
    }
    let row = scheduler::create_schedule(
        &state.pool,
        req.name.trim(),
        req.prompt.trim(),
        req.interval_minutes,
        req.output_path.trim(),
        req.enabled,
    )
    .await?;
    Ok(Json(row))
}

pub async fn update_report_schedule(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Result<Json<ReportSchedule>, ApiError> {
    scheduler::set_schedule_enabled(&state.pool, &id, req.enabled)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("Schedule not found"))
}

pub async fn delete_report_schedule(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<ActionAckDto>, ApiError> {
    if scheduler::delete_schedule(&state.pool, &id).await? {
        Ok(Json(ActionAckDto {
            status: "deleted",
            message: "Schedule deleted".to_string(),
        }))
    } else {
        Err(ApiError::not_found("Schedule not found"))
    }
}

pub async fn run_report_schedule(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let schedules = scheduler::list_schedules(&state.pool).await?;
    let schedule = schedules
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::not_found("Schedule not found"))?;
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let confirmer: Arc<dyn ConfirmationHandler> = Arc::new(AutoConfirmationHandler);
    let actions = build_action_service(&state, &watched_folder, confirmer)?
        .with_session_id("scheduler-manual");
    let msg = scheduler::run_schedule_now(&state.pool, &state.chat_service, &actions, &schedule)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(ActionAckDto {
        status: "generated",
        message: msg,
    }))
}

pub async fn undo_session_actions(
    State(state): State<AppState>,
    Json(req): Json<UndoSessionRequest>,
) -> Result<Json<UndoSessionResponseDto>, ApiError> {
    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let confirmer: Arc<dyn ConfirmationHandler> = Arc::new(AutoConfirmationHandler);
    let actions = build_action_service(&state, &watched_folder, confirmer)?;
    let results = actions
        .undo_session(req.session_id.trim())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(UndoSessionResponseDto {
        status: if results.is_empty() { "empty" } else { "undone" },
        undone_count: results.len(),
        summaries: results.into_iter().map(|r| r.summary).collect(),
    }))
}

pub async fn open_watched_folder(
    State(state): State<AppState>,
) -> Result<Json<ActionAckDto>, ApiError> {
    let dir = state.runtime.settings.read().await.watched_folder.clone();
    if !dir.exists() {
        return Err(ApiError::not_found("Watched folder does not exist"));
    }

    let os_path = os_display_path(&dir);

    #[cfg(target_os = "windows")]
    {
        // Windows explorer.exe treats `/` as a switch flag; always pass normalized backslashes!
        std::process::Command::new("explorer.exe")
            .arg(&os_path)
            .spawn()
            .map_err(|e| ApiError::internal(format!("Failed to launch Explorer: {}", e)))?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&os_path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&os_path).spawn();
    }

    Ok(Json(ActionAckDto {
        status: "opened",
        message: format!("Opened {}", os_path),
    }))
}

#[cfg(test)]
mod settings_cache_tests {
    use super::TuningFingerprint;
    use crate::runtime::RuntimeSettings;

    fn settings() -> RuntimeSettings {
        serde_json::from_value(serde_json::json!({
            "watched_folder": "C:/assistant",
            "completion_model": "test-model",
            "retrieval_top_k": 5
        }))
        .expect("runtime settings")
    }

    #[test]
    fn tuning_fingerprint_detects_only_retrieval_tuning_changes() {
        let mut changed_non_tuning = settings();
        let base = TuningFingerprint::from_settings(&changed_non_tuning);
        changed_non_tuning.daily_token_budget = 999_999;
        changed_non_tuning.monthly_cost_budget_usd = 12.5;
        changed_non_tuning.retrieval_top_k = 9;
        changed_non_tuning.completion_model = "other-model".to_string();
        changed_non_tuning.auto_index = false;
        changed_non_tuning.response_cache_enabled = false;
        assert!(!base.differs(&TuningFingerprint::from_settings(&changed_non_tuning)));

        let mut max_per_doc = settings();
        max_per_doc.max_chunks_per_doc += 1;
        assert!(base.differs(&TuningFingerprint::from_settings(&max_per_doc)));

        let mut query_expansion = settings();
        query_expansion.query_expansion_enabled = !query_expansion.query_expansion_enabled;
        assert!(base.differs(&TuningFingerprint::from_settings(&query_expansion)));

        let mut rerank = settings();
        rerank.rerank_enabled = !rerank.rerank_enabled;
        assert!(base.differs(&TuningFingerprint::from_settings(&rerank)));

        let mut rrf = settings();
        rrf.rrf_k += 1.0;
        assert!(base.differs(&TuningFingerprint::from_settings(&rrf)));
    }

    #[test]
    fn stream_chunk_events_serialize_with_type_tags() {
        use super::{stream_event_from_chunk, ChatStreamEventDto};
        use crate::repository::chunk_repository::RetrievedChunk;
        use crate::services::chat_service::ChatStreamChunk;
        use std::path::Path;
        use uuid::Uuid;

        let chunk = RetrievedChunk {
            chunk_id: Uuid::new_v4(),
            document_id: Uuid::new_v4(),
            file_name: "lecture.pdf".to_string(),
            file_path: "C:/assistant/lecture.pdf".to_string(),
            file_type: Some("pdf".to_string()),
            chunk_index: 0,
            content: "matched excerpt".to_string(),
            section_label: Some("Page 2".to_string()),
            heading: None,
            vector_distance: Some(0.2),
            fts_rank: None,
            rrf_score: 0.4,
        };
        let meta = stream_event_from_chunk(
            ChatStreamChunk::Sources {
                used_rag: true,
                effective_query: Some("query".to_string()),
                sources: vec![chunk],
                source_numbers: vec![1],
            },
            "gemini-test",
            Path::new("C:/assistant"),
        );
        let json = serde_json::to_value(&meta).expect("meta json");
        assert_eq!(json["type"], "meta");
        assert_eq!(json["model"], "gemini-test");
        assert_eq!(json["used_rag"], true);
        assert_eq!(json["sources"][0]["file_path"], "lecture.pdf");
        assert_eq!(json["sources"][0]["source_number"], 1);

        let delta = stream_event_from_chunk(
            ChatStreamChunk::Text("hi".to_string()),
            "gemini-test",
            Path::new("C:/assistant"),
        );
        let _: &ChatStreamEventDto = &delta;
        assert_eq!(
            serde_json::to_value(&delta).expect("delta json"),
            serde_json::json!({"type": "delta", "text": "hi"})
        );

        let non_rag = stream_event_from_chunk(
            ChatStreamChunk::Sources {
                used_rag: false,
                effective_query: None,
                sources: Vec::new(),
                source_numbers: Vec::new(),
            },
            "gemini-test",
            Path::new("C:/assistant"),
        );
        let non_rag_json = serde_json::to_value(&non_rag).expect("non-rag meta json");
        assert_eq!(non_rag_json["type"], "meta");
        assert_eq!(non_rag_json["used_rag"], false);
        assert_eq!(non_rag_json["sources"], serde_json::json!([]));

        let budget_error = ChatStreamEventDto::Error {
            error: "budget exceeded".to_string(),
            code: Some("budget_exceeded"),
        };
        let error_json = serde_json::to_value(&budget_error).expect("error json");
        assert_eq!(error_json["type"], "error");
        assert_eq!(error_json["code"], "budget_exceeded");
        assert_eq!(
            serde_json::to_value(ChatStreamEventDto::Error {
                error: "other".to_string(),
                code: None,
            })
            .expect("error json"),
            serde_json::json!({"type": "error", "error": "other"})
        );
    }
}
