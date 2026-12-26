use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use uuid::Uuid;

use crate::actions::guard::WorkspaceGuard;
use crate::api::dto::{
    EnqueueIngestRequest, EnqueueIngestResponseDto, IngestJobDto, IngestJobsQuery,
};
use crate::api::errors::ApiError;
use crate::api::AppState;
use crate::extractors::SupportedFormat;
use crate::models::ingestion_job::{
    INGEST_JOB_FAILED, INGEST_JOB_QUEUED, INGEST_JOB_RUNNING, INGEST_JOB_SUCCEEDED,
};
use crate::services::ingestion_queue::{EnqueueFailure, MAX_IDEMPOTENCY_KEY_BYTES};

const INGEST_LIST_DEFAULT_LIMIT: i64 = 50;
const INGEST_LIST_MAX_LIMIT: i64 = 200;
const INGEST_MAX_ATTEMPTS_LIMIT: i32 = 20;

/// Validate and normalize the optional idempotency key. Keys are trimmed;
/// blank or overlong keys are rejected before touching the database so an
/// oversized key cannot trigger a Postgres index error (`500`).
fn validate_idempotency_key(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    match raw {
        None => Ok(None),
        Some(key) => {
            let key = key.trim();
            if key.is_empty() {
                return Err(ApiError::bad_request("idempotency_key must not be empty"));
            }
            if key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
                return Err(ApiError::bad_request(format!(
                    "idempotency_key must be at most {} bytes",
                    MAX_IDEMPOTENCY_KEY_BYTES
                )));
            }
            Ok(Some(key.to_string()))
        }
    }
}

fn parse_limit(limit: Option<i64>) -> i64 {
    limit
        .unwrap_or(INGEST_LIST_DEFAULT_LIMIT)
        .clamp(1, INGEST_LIST_MAX_LIMIT)
}

fn enqueue_status_error(failure: &EnqueueFailure, message: String) -> ApiError {
    match failure {
        EnqueueFailure::SourceNotFound(_) | EnqueueFailure::SourceNotRegularFile(_) => {
            ApiError::not_found(message)
        }
        EnqueueFailure::UnsupportedFormat(_)
        | EnqueueFailure::SourceOutsideWorkspace(_)
        | EnqueueFailure::BackupPathBlocked(_)
        | EnqueueFailure::InvalidIdempotencyKey => ApiError::bad_request(message),
        EnqueueFailure::WorkspaceChanged | EnqueueFailure::IdempotencyKeyConflict => {
            ApiError::conflict(message)
        }
    }
}

/// Map typed queue/enqueue failures to honest HTTP statuses: missing/non-file
/// sources are `404`, validation/sandbox failures are `400`, idempotency or
/// workspace races are `409`, and unexpected database errors stay `500`.
pub(crate) fn map_enqueue_error(err: anyhow::Error) -> ApiError {
    match err.downcast_ref::<EnqueueFailure>() {
        Some(failure) => enqueue_status_error(failure, failure.to_string()),
        None => ApiError::internal(format!("{err:#}")),
    }
}

/// Like [`map_enqueue_error`], but prefixes the failure message with caller
/// context (e.g. noting that an upload was saved before queueing failed).
pub(crate) fn map_enqueue_error_with_context(context: &str, err: anyhow::Error) -> ApiError {
    match err.downcast_ref::<EnqueueFailure>() {
        Some(failure) => enqueue_status_error(failure, format!("{context}: {failure}")),
        None => ApiError::internal(format!("{context}: {err:#}")),
    }
}

/// Validate and normalize the optional `status` list filter.
fn parse_status_filter(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let status = raw.to_ascii_lowercase();
    match status.as_str() {
        INGEST_JOB_QUEUED | INGEST_JOB_RUNNING | INGEST_JOB_SUCCEEDED | INGEST_JOB_FAILED => {
            Ok(Some(status))
        }
        _ => Err(ApiError::bad_request(format!(
            "Invalid ingestion job status '{}'; expected queued, running, succeeded, or failed",
            raw
        ))),
    }
}

fn validate_max_attempts(max_attempts: Option<i32>) -> Result<Option<i32>, ApiError> {
    match max_attempts {
        Some(n) if !(1..=INGEST_MAX_ATTEMPTS_LIMIT).contains(&n) => Err(ApiError::bad_request(
            format!("max_attempts must be between 1 and {}", INGEST_MAX_ATTEMPTS_LIMIT),
        )),
        other => Ok(other),
    }
}

/// Queue a workspace document for durable background ingestion.
/// Returns 202 when a new job was created and 200 when an existing active or
/// idempotent job was reused.
pub async fn enqueue_ingest(
    State(state): State<AppState>,
    Json(req): Json<EnqueueIngestRequest>,
) -> Result<(StatusCode, Json<EnqueueIngestResponseDto>), ApiError> {
    let idempotency_key = validate_idempotency_key(req.idempotency_key.as_deref())?;
    let max_attempts = validate_max_attempts(req.max_attempts)?;

    let watched_folder = state.runtime.settings.read().await.watched_folder.clone();
    let guard = WorkspaceGuard::new(&watched_folder)?;
    let resolved = guard
        .resolve_safe(&req.path, false)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    if !resolved.is_file() {
        return Err(ApiError::not_found(format!(
            "File does not exist in the active workspace: {}",
            req.path
        )));
    }
    if !SupportedFormat::is_supported_path(&resolved) {
        return Err(ApiError::bad_request(format!(
            "Unsupported or ignored file type: {}",
            req.path
        )));
    }

    let (job, created) = state
        .ingestion_queue
        .enqueue(&resolved, idempotency_key.as_deref(), max_attempts)
        .await
        .map_err(map_enqueue_error)?;
    let status = if created {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };

    Ok((
        status,
        Json(EnqueueIngestResponseDto {
            job: IngestJobDto::from(job),
            created,
        }),
    ))
}

/// List ingestion jobs, newest queued first, optionally filtered by status.
pub async fn list_ingest_jobs(
    State(state): State<AppState>,
    Query(query): Query<IngestJobsQuery>,
) -> Result<Json<Vec<IngestJobDto>>, ApiError> {
    let status = parse_status_filter(query.status.as_deref())?;
    let limit = parse_limit(query.limit);

    let jobs = state
        .ingestion_queue
        .list_jobs(status.as_deref(), limit)
        .await?;
    Ok(Json(jobs.into_iter().map(IngestJobDto::from).collect()))
}

/// Fetch a single ingestion job by ID.
pub async fn get_ingest_job(
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<Json<IngestJobDto>, ApiError> {
    let job = state
        .ingestion_queue
        .get_job(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("Ingestion job not found"))?;
    Ok(Json(IngestJobDto::from(job)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_filter_accepts_known_statuses_and_rejects_others() {
        assert_eq!(parse_status_filter(None).expect("none"), None);
        assert_eq!(parse_status_filter(Some("  ")).expect("blank"), None);
        assert_eq!(
            parse_status_filter(Some(" RUNNING ")).expect("running"),
            Some("running".to_string())
        );
        assert_eq!(
            parse_status_filter(Some("failed")).expect("failed"),
            Some("failed".to_string())
        );
        assert!(parse_status_filter(Some("bogus")).is_err());
    }

    #[test]
    fn max_attempts_validation_enforces_repository_bounds() {
        assert_eq!(validate_max_attempts(None).expect("none"), None);
        assert_eq!(validate_max_attempts(Some(1)).expect("min"), Some(1));
        assert_eq!(validate_max_attempts(Some(20)).expect("max"), Some(20));
        assert!(validate_max_attempts(Some(0)).is_err());
        assert!(validate_max_attempts(Some(21)).is_err());
    }

    #[test]
    fn idempotency_key_validation_trims_and_bounds_length() {
        assert_eq!(validate_idempotency_key(None).expect("none"), None);
        assert_eq!(
            validate_idempotency_key(Some("  abc  ")).expect("trimmed"),
            Some("abc".to_string())
        );
        assert!(validate_idempotency_key(Some("   ")).is_err());
        let exact = "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES);
        assert_eq!(
            validate_idempotency_key(Some(&exact)).expect("exact limit"),
            Some(exact)
        );
        let too_long = "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES + 1);
        assert!(validate_idempotency_key(Some(&too_long)).is_err());
    }

    #[test]
    fn limit_is_clamped_to_supported_range() {
        assert_eq!(parse_limit(None), INGEST_LIST_DEFAULT_LIMIT);
        assert_eq!(parse_limit(Some(0)), 1);
        assert_eq!(parse_limit(Some(-5)), 1);
        assert_eq!(parse_limit(Some(25)), 25);
        assert_eq!(parse_limit(Some(9999)), INGEST_LIST_MAX_LIMIT);
    }

    #[test]
    fn enqueue_failures_map_to_typed_http_statuses() {
        use axum::response::IntoResponse;

        let cases: Vec<(EnqueueFailure, StatusCode)> = vec![
            (
                EnqueueFailure::SourceNotFound("/x".into()),
                StatusCode::NOT_FOUND,
            ),
            (
                EnqueueFailure::SourceNotRegularFile("/x".into()),
                StatusCode::NOT_FOUND,
            ),
            (
                EnqueueFailure::UnsupportedFormat("/x".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                EnqueueFailure::SourceOutsideWorkspace("/x".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                EnqueueFailure::BackupPathBlocked("/x".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                EnqueueFailure::InvalidIdempotencyKey,
                StatusCode::BAD_REQUEST,
            ),
            (
                EnqueueFailure::IdempotencyKeyConflict,
                StatusCode::CONFLICT,
            ),
            (EnqueueFailure::WorkspaceChanged, StatusCode::CONFLICT),
        ];
        for (failure, expected) in cases {
            let response = map_enqueue_error(anyhow::Error::new(failure.clone())).into_response();
            assert_eq!(response.status(), expected, "failure: {failure:?}");
        }
        let db_err = anyhow::anyhow!("connection refused").context("enqueue ingestion job");
        let response = map_enqueue_error(db_err).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
