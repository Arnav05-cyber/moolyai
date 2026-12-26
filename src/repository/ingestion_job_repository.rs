use std::fmt;

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::models::ingestion_job::{
    IngestionJob, INGEST_JOB_FAILED, INGEST_JOB_QUEUED, INGEST_JOB_RUNNING, INGEST_JOB_SUCCEEDED,
    INGEST_STAGE_FAILED, INGEST_STAGE_QUEUED,
};

const JOB_COLUMNS: &str = "id, idempotency_key, file_path, source_path, workspace_root, rerun_requested, file_name, file_type, status, stage, progress, attempts, max_attempts, outcome, document_id, chunk_count, error, queued_at, started_at, finished_at, updated_at, next_attempt_at, locked_by, locked_at, lease_expires_at";

/// Lease duration is clamped to a sane range [1s, 24h].
fn clamp_lease_secs(lease_secs: u64) -> f64 {
    lease_secs.clamp(1, 86_400) as f64
}

pub struct NewIngestionJob<'a> {
    pub id: Uuid,
    pub idempotency_key: Option<&'a str>,
    pub file_path: &'a str,
    /// Original-cased path used to read the file from disk; falls back to
    /// `file_path` when absent.
    pub source_path: Option<&'a str>,
    /// Normalized workspace root the job belongs to, if known.
    pub workspace_root: Option<&'a str>,
    pub file_name: &'a str,
    pub file_type: Option<&'a str>,
    pub max_attempts: i32,
}

/// Typed enqueue failures callers can distinguish (e.g. HTTP 409 for a key
/// reused with a different file/workspace).
#[derive(Debug)]
pub enum EnqueueJobError {
    Database(sqlx::Error),
    IdempotencyKeyConflict {
        key: String,
        existing_file_path: String,
        existing_workspace_root: Option<String>,
    },
}

impl fmt::Display for EnqueueJobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnqueueJobError::Database(err) => write!(f, "{err}"),
            EnqueueJobError::IdempotencyKeyConflict { .. } => write!(
                f,
                "Idempotency key is already bound to a different file or workspace; use a new key"
            ),
        }
    }
}

impl std::error::Error for EnqueueJobError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EnqueueJobError::Database(err) => Some(err),
            EnqueueJobError::IdempotencyKeyConflict { .. } => None,
        }
    }
}

impl From<sqlx::Error> for EnqueueJobError {
    fn from(err: sqlx::Error) -> Self {
        EnqueueJobError::Database(err)
    }
}

async fn fetch_job_by_idempotency_key(
    conn: &mut PgConnection,
    key: &str,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let sql = format!(
        "SELECT {} FROM ingestion_jobs j
         WHERE j.idempotency_key = $1
            OR EXISTS (
                SELECT 1 FROM ingestion_job_idempotency_aliases a
                WHERE a.idempotency_key = $1 AND a.job_id = j.id
            )
         ORDER BY CASE WHEN j.idempotency_key = $1 THEN 0 ELSE 1 END, j.queued_at DESC, j.id DESC
         LIMIT 1",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(key)
        .fetch_optional(&mut *conn)
        .await
}

async fn fetch_active_job_by_path(
    conn: &mut PgConnection,
    file_path: &str,
    workspace_root: Option<&str>,
    for_update: bool,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let lock_clause = if for_update { " FOR UPDATE" } else { "" };
    let sql = format!(
        "SELECT {} FROM ingestion_jobs
         WHERE file_path = $1
           AND workspace_root IS NOT DISTINCT FROM $2
           AND status IN ('queued', 'running')
         ORDER BY queued_at DESC, id DESC
         LIMIT 1{}",
        JOB_COLUMNS, lock_clause
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(file_path)
        .bind(workspace_root)
        .fetch_optional(&mut *conn)
        .await
}

/// A reused job must belong to the same file path and workspace as the
/// requested key/path; otherwise the caller reused a key for something else.
fn ensure_reused_job_matches(
    key: Option<&str>,
    job: IngestionJob,
    expected_path: &str,
    expected_workspace: Option<&str>,
) -> Result<IngestionJob, EnqueueJobError> {
    if job.file_path != expected_path
        || job.workspace_root.as_deref() != expected_workspace
    {
        if let Some(key) = key {
            return Err(EnqueueJobError::IdempotencyKeyConflict {
                key: key.to_string(),
                existing_file_path: job.file_path,
                existing_workspace_root: job.workspace_root,
            });
        }
        // Without an idempotency key, active-path lookup is already scoped to
        // the exact path/workspace, so this is an unexpected out-of-band row.
        return Err(EnqueueJobError::Database(sqlx::Error::RowNotFound));
    }
    Ok(job)
}

/// Enqueue a job, honoring idempotency keys and deduplicating active work for
/// the same file path/workspace. If an active job is already *running* and a
/// new (non-idempotent) enqueue arrives for the same path, set
/// `rerun_requested` so the worker performs another pass with the latest file
/// contents instead of silently dropping the request. Returns `(job, created)`.
pub async fn enqueue_job(
    pool: &PgPool,
    new: &NewIngestionJob<'_>,
) -> Result<(IngestionJob, bool), EnqueueJobError> {
    let key = new
        .idempotency_key
        .map(str::trim)
        .filter(|k| !k.is_empty());

    // Per-key and per-path advisory locks serialize concurrent enqueue
    // callers (including alias-key persistence) without blocking workers.
    for _ in 0..3 {
        let mut tx = pool.begin().await?;

        if let Some(key) = key {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("ingestion-key:{key}"))
                .execute(&mut *tx)
                .await?;
        }
        let path_lock = format!(
            "ingestion-path:{}:{}",
            new.workspace_root.unwrap_or(""),
            new.file_path
        );
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(&path_lock)
            .execute(&mut *tx)
            .await?;

        if let Some(key) = key {
            if let Some(job) = fetch_job_by_idempotency_key(&mut *tx, key).await? {
                let job = ensure_reused_job_matches(
                    Some(key),
                    job,
                    new.file_path,
                    new.workspace_root,
                )?;
                tx.commit().await?;
                return Ok((job, false));
            }
        }

        // Even with a fresh idempotency key, never create a second active job
        // for the same path/workspace; remember the key as an alias when
        // deduplicating and request a rerun if the active job is already
        // running against potentially older file contents.
        if let Some(active) = fetch_active_job_by_path(
            &mut *tx,
            new.file_path,
            new.workspace_root,
            true,
        )
        .await?
        {
            let mut active = active;
            if active.status == INGEST_JOB_RUNNING && !active.rerun_requested {
                let refreshed = sqlx::query_as::<_, IngestionJob>(&format!(
                    "UPDATE ingestion_jobs
                     SET rerun_requested = TRUE, updated_at = NOW()
                     WHERE id = $1
                     RETURNING {}",
                    JOB_COLUMNS
                ))
                .bind(active.id)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(job) = refreshed {
                    active = job;
                }
            }
            if let Some(key) = key {
                sqlx::query(
                    "INSERT INTO ingestion_job_idempotency_aliases (idempotency_key, job_id)
                     VALUES ($1, $2)
                     ON CONFLICT (idempotency_key) DO NOTHING",
                )
                .bind(key)
                .bind(active.id)
                .execute(&mut *tx)
                .await?;
                let job = fetch_job_by_idempotency_key(&mut *tx, key)
                    .await?
                    .unwrap_or(active);
                let job = ensure_reused_job_matches(
                    Some(key),
                    job,
                    new.file_path,
                    new.workspace_root,
                )?;
                tx.commit().await?;
                return Ok((job, false));
            }
            tx.commit().await?;
            return Ok((active, false));
        }

        let sql = format!(
            "INSERT INTO ingestion_jobs
                (id, idempotency_key, file_path, source_path, workspace_root, file_name, file_type, max_attempts, status, stage, progress, next_attempt_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'queued', 'queued', 0, NOW())
             ON CONFLICT DO NOTHING
             RETURNING {}",
            JOB_COLUMNS
        );
        let inserted = sqlx::query_as::<_, IngestionJob>(&sql)
            .bind(new.id)
            .bind(key)
            .bind(new.file_path)
            .bind(new.source_path)
            .bind(new.workspace_root)
            .bind(new.file_name)
            .bind(new.file_type)
            .bind(new.max_attempts.clamp(1, 20))
            .fetch_optional(&mut *tx)
            .await?;

        if let Some(job) = inserted {
            tx.commit().await?;
            return Ok((job, true));
        }

        // Conflict from an out-of-band writer: inspect again before retrying.
        if let Some(key) = key {
            if let Some(job) = fetch_job_by_idempotency_key(&mut *tx, key).await? {
                let job = ensure_reused_job_matches(
                    Some(key),
                    job,
                    new.file_path,
                    new.workspace_root,
                )?;
                tx.commit().await?;
                return Ok((job, false));
            }
        }
        if let Some(active) = fetch_active_job_by_path(
            &mut *tx,
            new.file_path,
            new.workspace_root,
            true,
        )
        .await?
        {
            tx.commit().await?;
            return Ok((active, false));
        }
        tx.commit().await?;
    }

    Err(EnqueueJobError::Database(sqlx::Error::RowNotFound))
}

pub async fn get_job(pool: &PgPool, id: &Uuid) -> Result<Option<IngestionJob>, sqlx::Error> {
    let sql = format!("SELECT {} FROM ingestion_jobs WHERE id = $1", JOB_COLUMNS);
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn list_jobs(
    pool: &PgPool,
    status: Option<&str>,
    limit: i64,
    workspace_root: Option<&str>,
) -> Result<Vec<IngestionJob>, sqlx::Error> {
    let status = status.map(str::trim).filter(|s| !s.is_empty());
    let sql = format!(
        "SELECT {} FROM ingestion_jobs
         WHERE ($1::text IS NULL OR status = $1)
           AND ($3::text IS NULL OR workspace_root = $3)
         ORDER BY queued_at DESC, id DESC
         LIMIT $2",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(status)
        .bind(limit.clamp(1, 200))
        .bind(workspace_root)
        .fetch_all(pool)
        .await
}

/// Atomically claim the oldest due queued job for `worker_id`.
///
/// Uses `FOR UPDATE SKIP LOCKED` so multiple workers can poll concurrently
/// without handing the same job to two workers. Each claim gets a unique
/// fencing token (`<worker_id>:<uuid>`) stored in `locked_by`; every later
/// mutation must present that exact token, so an old attempt can never mutate
/// a newer attempt of the same job even under the same worker ID.
#[cfg_attr(not(test), allow(dead_code))]
pub async fn claim_next_job(
    pool: &PgPool,
    worker_id: &str,
    lease_secs: u64,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    claim_next_job_in_workspace(pool, worker_id, lease_secs, None).await
}

/// Claim the oldest due queued job, optionally restricted to jobs belonging
/// to `workspace_root`. Workers pass their active workspace so queued jobs
/// left behind by another workspace are never picked up.
pub async fn claim_next_job_in_workspace(
    pool: &PgPool,
    worker_id: &str,
    lease_secs: u64,
    workspace_root: Option<&str>,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let claim_token = format!("{}:{}", worker_id, Uuid::new_v4());
    let lease = clamp_lease_secs(lease_secs);
    let sql = format!(
        "UPDATE ingestion_jobs
         SET status = 'running',
             stage = 'extracting',
             progress = 5,
             attempts = attempts + 1,
             locked_by = $1,
             locked_at = NOW(),
             lease_expires_at = NOW() + make_interval(secs => $2::double precision),
             started_at = COALESCE(started_at, NOW()),
             updated_at = NOW()
         WHERE id = (
             SELECT id FROM ingestion_jobs
             WHERE status = 'queued' AND next_attempt_at <= NOW()
               AND ($3::text IS NULL OR workspace_root = $3)
             ORDER BY next_attempt_at ASC, queued_at ASC
             FOR UPDATE SKIP LOCKED
             LIMIT 1
         )
         RETURNING {}",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(claim_token)
        .bind(lease)
        .bind(workspace_root)
        .fetch_optional(pool)
        .await
}

/// Update progress for a job still owned by `claim_token`; progress never
/// moves backwards. Returns false if the job was stolen/completed.
pub async fn update_job_progress(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    stage: &str,
    progress: i32,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET stage = CASE
                 WHEN array_position(ARRAY['queued','extracting','embedding','storing','done','failed'], $3)
                      >= array_position(ARRAY['queued','extracting','embedding','storing','done','failed'], stage)
                 THEN $3 ELSE stage END,
             progress = CASE
                 WHEN array_position(ARRAY['queued','extracting','embedding','storing','done','failed'], $3)
                      >= array_position(ARRAY['queued','extracting','embedding','storing','done','failed'], stage)
                 THEN GREATEST(progress, $4) ELSE progress END,
             updated_at = NOW()
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
    )
    .bind(id)
    .bind(claim_token)
    .bind(stage)
    .bind(progress.clamp(0, 100))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Extend the lease of a running job (worker heartbeat).
pub async fn extend_job_lease(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    lease_secs: u64,
) -> Result<bool, sqlx::Error> {
    let lease = clamp_lease_secs(lease_secs);
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET lease_expires_at = NOW() + make_interval(secs => $3::double precision),
             updated_at = NOW()
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
    )
    .bind(id)
    .bind(claim_token)
    .bind(lease)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Mark a running job succeeded, or requeue it in place when a newer rerun
/// request arrived while the attempt was running. The rerun gets a fresh
/// retry budget and starts from `queued` so the worker reads the latest file
/// contents. Returns the updated row, or `None` if the claim token was lost.
pub async fn complete_job(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    outcome: &str,
    document_id: Option<Uuid>,
    chunk_count: Option<i32>,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let sql = format!(
        "UPDATE ingestion_jobs
         SET status = CASE WHEN rerun_requested THEN $3 ELSE $4 END,
             stage = CASE WHEN rerun_requested THEN $5 ELSE $6 END,
             progress = CASE WHEN rerun_requested THEN 0 ELSE 100 END,
             attempts = CASE WHEN rerun_requested THEN 0 ELSE attempts END,
             outcome = CASE WHEN rerun_requested THEN NULL ELSE $7 END,
             document_id = CASE WHEN rerun_requested THEN NULL ELSE $8 END,
             chunk_count = CASE WHEN rerun_requested THEN NULL ELSE $9 END,
             error = NULL,
             finished_at = CASE WHEN rerun_requested THEN NULL ELSE NOW() END,
             started_at = CASE WHEN rerun_requested THEN NULL ELSE started_at END,
             next_attempt_at = CASE WHEN rerun_requested THEN NOW() ELSE next_attempt_at END,
             rerun_requested = FALSE,
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'running' AND locked_by = $2
         RETURNING {}",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(id)
        .bind(claim_token)
        .bind(INGEST_JOB_QUEUED)
        .bind(INGEST_JOB_SUCCEEDED)
        .bind(INGEST_STAGE_QUEUED)
        .bind("done")
        .bind(outcome)
        .bind(document_id)
        .bind(chunk_count)
        .fetch_optional(pool)
        .await
}

/// Record a failed attempt: requeue with exponential backoff
/// (`retry_base_secs * 2^(attempts - 1)`, capped at one hour) while the retry
/// budget remains, otherwise transition to terminal `failed`. The backoff
/// deadline is computed from DB `NOW()` in the same fenced UPDATE so there is
/// no separate read or application-clock skew.
///
/// If a rerun was requested while this (final) attempt was running, transition
/// back to `queued` with a fresh retry budget instead of dropping the newer
/// request. Any requeue clears `rerun_requested` because the next attempt
/// reads the latest file contents.
pub async fn fail_job_attempt(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    error: &str,
    retry_base_secs: u64,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let base = retry_base_secs.clamp(1, 86_400) as f64;
    let sql = format!(
        "UPDATE ingestion_jobs
         SET status = CASE
                 WHEN attempts < max_attempts OR rerun_requested THEN $3
                 ELSE $4
             END,
             stage = CASE
                 WHEN attempts < max_attempts OR rerun_requested THEN $5
                 ELSE $6
             END,
             progress = CASE
                 WHEN attempts < max_attempts OR rerun_requested THEN 0
                 ELSE progress
             END,
             attempts = CASE
                 WHEN attempts >= max_attempts AND rerun_requested THEN 0
                 ELSE attempts
             END,
             next_attempt_at = CASE
                 WHEN attempts < max_attempts THEN
                     NOW() + make_interval(secs => LEAST($7::double precision * POWER(2, LEAST(GREATEST(attempts - 1, 0), 20)), 3600))
                 WHEN rerun_requested THEN NOW()
                 ELSE next_attempt_at
             END,
             finished_at = CASE
                 WHEN attempts < max_attempts OR rerun_requested THEN NULL
                 ELSE NOW()
             END,
             rerun_requested = FALSE,
             error = $8,
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'running' AND locked_by = $2
         RETURNING {}",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(id)
        .bind(claim_token)
        .bind(INGEST_JOB_QUEUED)
        .bind(INGEST_JOB_FAILED)
        .bind(INGEST_STAGE_QUEUED)
        .bind(INGEST_STAGE_FAILED)
        .bind(base)
        .bind(error)
        .fetch_optional(pool)
        .await
}

/// Terminally fail a running job without consuming further retry budget,
/// e.g. when the workspace changed while it was running or its source path
/// resolved outside the active workspace. Fenced by the exact claim token.
pub async fn fail_job(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    error: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'failed',
             stage = 'failed',
             error = $3,
             rerun_requested = FALSE,
             finished_at = NOW(),
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
    )
    .bind(id)
    .bind(claim_token)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Fail queued/running jobs that belong to a different workspace, used when
/// the watched folder changes or the server starts in a new workspace.
pub async fn fail_jobs_outside_workspace(
    pool: &PgPool,
    workspace_root: &str,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'failed',
             stage = 'failed',
             error = 'Workspace changed before job completed',
             rerun_requested = FALSE,
             finished_at = NOW(),
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE status IN ('queued', 'running')
           AND workspace_root IS DISTINCT FROM $1",
    )
    .bind(workspace_root)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Fail a still-queued job, e.g. when the workspace changes while its enqueue
/// transaction is in flight.
pub async fn fail_queued_job(pool: &PgPool, id: &Uuid, error: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'failed',
             stage = 'failed',
             error = $2,
             rerun_requested = FALSE,
             finished_at = NOW(),
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'queued'",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Release a claimed job back to the queue without consuming an attempt, e.g.
/// when the server shuts down while ingestion is in flight. Fenced by the
/// exact claim token so a stale worker cannot release another attempt.
pub async fn release_job(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    reason: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'queued',
             stage = 'queued',
             progress = 0,
             attempts = GREATEST(attempts - 1, 0),
             next_attempt_at = NOW(),
             error = $3,
             rerun_requested = FALSE,
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
    )
    .bind(id)
    .bind(claim_token)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Requeue or fail jobs whose worker lease expired (e.g. process crash).
/// Returns `(requeued, failed)` counts.
pub async fn recover_stale_jobs(pool: &PgPool) -> Result<(u64, u64), sqlx::Error> {
    let requeued = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'queued',
             stage = 'queued',
             progress = 0,
             attempts = CASE WHEN attempts >= max_attempts THEN 0 ELSE attempts END,
             rerun_requested = FALSE,
             next_attempt_at = NOW(),
             error = 'Worker lease expired before completion',
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE status = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at < NOW()
           AND (attempts < max_attempts OR rerun_requested)",
    )
    .execute(pool)
    .await?
    .rows_affected();

    let failed = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'failed',
             stage = 'failed',
             rerun_requested = FALSE,
             finished_at = NOW(),
             error = 'Worker lease expired and retry budget exhausted',
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE status = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at < NOW()
           AND attempts >= max_attempts
           AND NOT rerun_requested",
    )
    .execute(pool)
    .await?
    .rows_affected();

    Ok((requeued, failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    /// Serializes DB queue tests via a session-independent transaction-scoped
    /// advisory lock; dropping the transaction releases the lock even on panic.
    async fn test_pool() -> Option<(PgPool, sqlx::Transaction<'static, sqlx::Postgres>)> {
        let Ok(url) = std::env::var("FOLIO_TEST_DATABASE_URL") else {
            eprintln!("skipping ingestion job DB test (FOLIO_TEST_DATABASE_URL not set)");
            return None;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await
            .expect("connect test database");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("run migrations");
        let mut lock = pool.begin().await.expect("begin advisory lock tx");
        sqlx::query("SELECT pg_advisory_xact_lock(742001)")
            .execute(&mut *lock)
            .await
            .expect("acquire test advisory lock");
        // Isolate from stale rows left behind by an interrupted earlier test.
        sqlx::query(
            "DELETE FROM ingestion_jobs
             WHERE file_path LIKE '/test/%' OR file_path LIKE '%/folio-queue-test-%'",
        )
        .execute(&pool)
        .await
        .expect("clean prior test jobs");
        Some((pool, lock))
    }

    async fn cleanup(pool: &PgPool, ids: &[Uuid]) {
        if ids.is_empty() {
            return;
        }
        let _ = sqlx::query("DELETE FROM ingestion_jobs WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .execute(pool)
            .await;
    }

    async fn make_due_oldest(pool: &PgPool, id: Uuid) {
        sqlx::query(
            "UPDATE ingestion_jobs
             SET next_attempt_at = TIMESTAMPTZ '2000-01-01 00:00:00+00'
             WHERE id = $1",
        )
        .bind(id)
        .execute(pool)
        .await
        .expect("make job due");
    }

    #[tokio::test]
    async fn enqueue_is_idempotent_and_dedupes_active_path() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/ingest-{}.pdf", unique);
        let key = format!("test-key-{}", unique);
        let first_id = Uuid::new_v4();
        let mut ids = vec![first_id];

        let new = NewIngestionJob {
            id: first_id,
            idempotency_key: Some(&key),
            file_path: &path,
            source_path: Some("C:/Test/Ingest.PDF"),
            workspace_root: Some("/test"),
            file_name: "ingest.pdf",
            file_type: Some("pdf"),
            max_attempts: 3,
        };
        let (first, created) = enqueue_job(&pool, &new).await.expect("enqueue");
        assert!(created);
        assert_eq!(first.source_path.as_deref(), Some("C:/Test/Ingest.PDF"));
        assert_eq!(first.status, "queued");
        assert_eq!(first.stage, "queued");
        assert_eq!(first.progress, 0);
        assert_eq!(first.attempts, 0);

        let second_id = Uuid::new_v4();
        let (again, created_again) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: second_id,
                ..new
            },
        )
        .await
        .expect("idempotent enqueue");
        assert!(!created_again);
        assert_eq!(again.id, first_id);

        // A different key for the same path also reuses the active job.
        let other_key = format!("other-key-{}", unique);
        let (keyed_dedupe, created_keyed) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                idempotency_key: Some(&other_key),
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "ingest.pdf",
                file_type: Some("pdf"),
                max_attempts: 3,
            },
        )
        .await
        .expect("keyed path dedupe");
        assert!(!created_keyed);
        assert_eq!(keyed_dedupe.id, first_id);

        // No key: an active job for the same path is reused.
        let other_id = Uuid::new_v4();
        let (deduped, created_deduped) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: other_id,
                idempotency_key: None,
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "ingest.pdf",
                file_type: Some("pdf"),
                max_attempts: 3,
            },
        )
        .await
        .expect("path dedupe");
        assert!(!created_deduped);
        assert_eq!(deduped.id, first_id);

        // Once the first job is terminal, a fresh enqueue without key creates a new job.
        let mut tx = pool.begin().await.expect("tx");
        sqlx::query("UPDATE ingestion_jobs SET status = 'succeeded' WHERE id = $1")
            .bind(first_id)
            .execute(&mut *tx)
            .await
            .expect("finish first");
        tx.commit().await.expect("commit");

        // The alias key supplied while the job was active still maps to the
        // original (now terminal) job instead of being silently discarded.
        let (alias_again, created_alias) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                idempotency_key: Some(&other_key),
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "ingest.pdf",
                file_type: Some("pdf"),
                max_attempts: 3,
            },
        )
        .await
        .expect("alias idempotent enqueue");
        assert!(!created_alias);
        assert_eq!(alias_again.id, first_id);

        let third_id = Uuid::new_v4();
        ids.push(third_id);
        let (third, created_third) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: third_id,
                idempotency_key: None,
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "ingest.pdf",
                file_type: Some("pdf"),
                max_attempts: 3,
            },
        )
        .await
        .expect("new job after terminal");
        assert!(created_third);
        assert_eq!(third.id, third_id);

        cleanup(&pool, &ids).await;
    }

    #[tokio::test]
    async fn concurrent_enqueue_for_same_path_creates_one_active_job() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/race-{}.pdf", unique);
        let key1 = format!("race-key-a-{}", unique);
        let key2 = format!("race-key-b-{}", unique);
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();

        let new1 = NewIngestionJob {
            id: id1,
            idempotency_key: Some(&key1),
            file_path: &path,
            source_path: None,
            workspace_root: Some("/test"),
            file_name: "race.pdf",
            file_type: Some("pdf"),
            max_attempts: 3,
        };
        let new2 = NewIngestionJob {
            id: id2,
            idempotency_key: Some(&key2),
            file_path: &path,
            source_path: None,
            workspace_root: Some("/test"),
            file_name: "race.pdf",
            file_type: Some("pdf"),
            max_attempts: 3,
        };
        let (r1, r2) = tokio::join!(
            enqueue_job(&pool, &new1),
            enqueue_job(&pool, &new2)
        );
        let (j1, c1) = r1.expect("first enqueue");
        let (j2, c2) = r2.expect("second enqueue");
        assert_ne!(c1, c2, "exactly one concurrent enqueue must win");
        assert_eq!(j1.id, j2.id, "both callers see the same active job");
        assert_eq!(j1.file_path, path);

        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ingestion_jobs
             WHERE file_path = $1 AND status IN ('queued', 'running')",
        )
        .bind(&path)
        .fetch_one(&pool)
        .await
        .expect("count active");
        assert_eq!(active_count, 1);

        cleanup(&pool, &[id1, id2]).await;
    }

    #[tokio::test]
    async fn claim_progress_complete_and_list_are_consistent() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/flow-{}.md", unique);
        let id = Uuid::new_v4();
        let key = format!("flow-key-{}", unique);
        enqueue_job(
            &pool,
            &NewIngestionJob {
                id,
                idempotency_key: Some(&key),
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "flow.md",
                file_type: Some("md"),
                max_attempts: 2,
            },
        )
        .await
        .expect("enqueue");
        make_due_oldest(&pool, id).await;

        let worker = format!("worker-{}", unique);
        let claimed = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        assert_eq!(claimed.status, "running");
        assert_eq!(claimed.stage, "extracting");
        assert_eq!(claimed.progress, 5);
        assert_eq!(claimed.attempts, 1);
        let token = claimed.locked_by.clone().expect("claim token");
        assert!(
            token.starts_with(&format!("{}:", worker)),
            "claim token should be scoped to worker id: {token}"
        );
        assert!(claimed.started_at.is_some());
        assert!(claimed.lease_expires_at.is_some());

        assert!(update_job_progress(&pool, &claimed.id, &token, "embedding", 55)
            .await
            .expect("progress"));
        // Progress and stage are monotonic; a lower update changes neither.
        assert!(update_job_progress(&pool, &claimed.id, &token, "extracting", 15)
            .await
            .expect("progress monotonic"));
        let mid = get_job(&pool, &claimed.id).await.expect("get").expect("row");
        assert_eq!(mid.stage, "embedding");
        assert_eq!(mid.progress, 55);

        // Out-of-order stages never regress and cannot advance progress past a
        // later stage that was already recorded.
        assert!(update_job_progress(&pool, &claimed.id, &token, "storing", 70)
            .await
            .expect("storing progress"));
        assert!(update_job_progress(&pool, &claimed.id, &token, "embedding", 80)
            .await
            .expect("late embedding progress"));
        let ordered = get_job(&pool, &claimed.id).await.expect("get").expect("row");
        assert_eq!(ordered.stage, "storing");
        assert_eq!(ordered.progress, 70);

        // A different worker (or the bare worker id without claim token) and a
        // stale/forged token cannot mutate or finish the job.
        for bad_token in ["intruder", worker.as_str()] {
            assert!(
                !update_job_progress(&pool, &claimed.id, bad_token, "storing", 90)
                    .await
                    .expect("intruder progress")
            );
            assert!(!extend_job_lease(&pool, &claimed.id, bad_token, 60)
                .await
                .expect("intruder heartbeat"));
            assert!(complete_job(&pool, &claimed.id, bad_token, "ingested", None, Some(3))
                .await
                .expect("intruder complete")
                .is_none());
        }

        let doc_id = Uuid::new_v4();
        let completed = complete_job(&pool, &claimed.id, &token, "updated", Some(doc_id), Some(7))
            .await
            .expect("complete")
            .expect("completed row");
        assert_eq!(completed.status, "succeeded");
        let done = get_job(&pool, &claimed.id).await.expect("get").expect("row");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.stage, "done");
        assert_eq!(done.progress, 100);
        assert_eq!(done.outcome.as_deref(), Some("updated"));
        assert_eq!(done.document_id, Some(doc_id));
        assert_eq!(done.chunk_count, Some(7));
        assert!(done.error.is_none());
        assert!(done.finished_at.is_some());
        assert!(done.locked_by.is_none());
        assert!(done.is_terminal());

        let listed = list_jobs(&pool, Some("succeeded"), 200, Some("/test"))
            .await
            .expect("list");
        assert!(listed.iter().any(|j| j.id == id));
        let failed_list = list_jobs(&pool, Some("failed"), 200, Some("/test"))
            .await
            .expect("list");
        assert!(!failed_list.iter().any(|j| j.id == id));
        // Listing is scoped to the active workspace.
        let other_workspace = list_jobs(&pool, None, 200, Some("/test/other"))
            .await
            .expect("scoped list");
        assert!(!other_workspace.iter().any(|j| j.id == id));

        cleanup(&pool, &[id]).await;
    }

    #[tokio::test]
    async fn failure_retries_with_backoff_then_becomes_terminal() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/retry-{}.pdf", unique);
        let id = Uuid::new_v4();
        enqueue_job(
            &pool,
            &NewIngestionJob {
                id,
                idempotency_key: None,
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "retry.pdf",
                file_type: Some("pdf"),
                max_attempts: 3,
            },
        )
        .await
        .expect("enqueue");
        make_due_oldest(&pool, id).await;
        let worker = format!("worker-{}", unique);

        let first = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        assert_eq!(first.id, id);
        assert_eq!(first.attempts, 1);
        let token = first.locked_by.clone().expect("claim token");

        let retried = fail_job_attempt(&pool, &id, &token, "transient failure", 30)
            .await
            .expect("fail attempt")
            .expect("row");
        assert_eq!(retried.status, "queued");
        assert_eq!(retried.stage, "queued");
        assert_eq!(retried.progress, 0);
        assert_eq!(retried.attempts, 1);
        assert_eq!(retried.error.as_deref(), Some("transient failure"));
        assert!(retried.finished_at.is_none());
        let backoff = retried.next_attempt_at - Utc::now();
        assert!(
            backoff > Duration::seconds(20) && backoff <= Duration::seconds(35),
            "first retry backoff should be about 30s, got {backoff}"
        );
        assert!(retried.locked_by.is_none());
        assert!(retried.lease_expires_at.is_none());

        // Not claimable until backoff elapses, and the old token is fenced.
        assert!(claim_next_job(&pool, &worker, 60).await.expect("claim").is_none());
        assert!(fail_job_attempt(&pool, &id, &token, "duplicate report", 30)
            .await
            .expect("stale fail")
            .is_none());

        // Fast-forward the due time, then exhaust the retry budget.
        make_due_oldest(&pool, id).await;
        let second = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        assert_eq!(second.id, id);
        assert_eq!(second.attempts, 2);
        assert_eq!(second.stage, "extracting");
        assert_eq!(second.progress, 5);
        let token2 = second.locked_by.clone().expect("claim token");
        assert_ne!(token2, token, "each claim must get a fresh fencing token");

        // The previous attempt's token cannot mutate the new attempt.
        assert!(fail_job_attempt(&pool, &id, &token, "old attempt", 30)
            .await
            .expect("old token fail")
            .is_none());
        assert!(complete_job(&pool, &id, &token, "ingested", None, Some(1))
            .await
            .expect("old token complete")
            .is_none());
        assert!(!update_job_progress(&pool, &id, &token, "storing", 99)
            .await
            .expect("old token progress"));

        let retried2 = fail_job_attempt(&pool, &id, &token2, "transient failure 2", 30)
            .await
            .expect("fail attempt 2")
            .expect("row");
        assert_eq!(retried2.status, "queued");
        assert_eq!(retried2.stage, "queued");
        assert_eq!(retried2.progress, 0);
        assert_eq!(retried2.attempts, 2);
        let backoff2 = retried2.next_attempt_at - Utc::now();
        assert!(
            backoff2 > Duration::seconds(50) && backoff2 <= Duration::seconds(70),
            "second retry backoff should double to about 60s, got {backoff2}"
        );

        make_due_oldest(&pool, id).await;
        let third = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        assert_eq!(third.attempts, 3);
        assert_eq!(third.progress, 5);
        let token3 = third.locked_by.clone().expect("claim token");

        let terminal = fail_job_attempt(&pool, &id, &token3, "permanent failure", 30)
            .await
            .expect("fail attempt 3")
            .expect("row");
        assert_eq!(terminal.status, "failed");
        assert_eq!(terminal.stage, "failed");
        assert_eq!(terminal.attempts, 3);
        assert_eq!(terminal.error.as_deref(), Some("permanent failure"));
        assert!(terminal.finished_at.is_some());
        assert!(terminal.is_terminal());

        // Stale worker/token cannot fail a job anymore.
        assert!(fail_job_attempt(&pool, &id, "intruder", "late", 30)
            .await
            .expect("late fail")
            .is_none());
        assert!(fail_job_attempt(&pool, &id, &token3, "late fail", 30)
            .await
            .expect("late fenced fail")
            .is_none());

        cleanup(&pool, &[id]).await;
    }

    #[tokio::test]
    async fn stale_running_jobs_are_requeued_or_failed_by_budget() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path_requeue = format!("/test/stale-a-{}.pdf", unique);
        let path_fail = format!("/test/stale-b-{}.pdf", unique);
        let id_a = Uuid::new_v4();
        let id_b = Uuid::new_v4();
        for (id, path, max_attempts) in [
            (id_a, path_requeue.as_str(), 3),
            (id_b, path_fail.as_str(), 1),
        ] {
            enqueue_job(
                &pool,
                &NewIngestionJob {
                    id,
                    idempotency_key: None,
                    file_path: path,
                    source_path: None,
                    workspace_root: Some("/test"),
                    file_name: "stale.pdf",
                    file_type: Some("pdf"),
                    max_attempts,
                },
            )
            .await
            .expect("enqueue");
            make_due_oldest(&pool, id).await;
        }

        // Simulate two workers that claimed jobs and then died with expired leases.
        let worker = format!("dead-worker-{}", unique);
        let claimed_a = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("job");
        let claimed_b = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("job");
        assert_eq!(claimed_a.id, id_a);
        assert_eq!(claimed_b.id, id_b);

        sqlx::query(
            "UPDATE ingestion_jobs
             SET lease_expires_at = NOW() - INTERVAL '1 minute'
             WHERE id = ANY($1)",
        )
        .bind(vec![id_a, id_b])
        .execute(&pool)
        .await
        .expect("expire leases");

        recover_stale_jobs(&pool).await.expect("recover");

        let recovered_a = get_job(&pool, &id_a).await.expect("get").expect("row");
        assert_eq!(recovered_a.status, "queued");
        assert_eq!(recovered_a.stage, "queued");
        assert_eq!(recovered_a.progress, 0);
        assert!(recovered_a.error.as_deref().unwrap_or_default().contains("lease expired"));
        assert!(recovered_a.locked_by.is_none());
        assert!(recovered_a.finished_at.is_none());

        let recovered_b = get_job(&pool, &id_b).await.expect("get").expect("row");
        assert_eq!(recovered_b.status, "failed");
        assert_eq!(recovered_b.stage, "failed");
        assert!(recovered_b.finished_at.is_some());
        assert!(recovered_b.locked_by.is_none());

        // Same worker re-claims the requeued job after recovery; the old claim
        // token must not be able to finish or mutate the new attempt.
        let old_token = claimed_a.locked_by.clone().expect("old token");
        let reclaimed = claim_next_job(&pool, &worker, 60)
            .await
            .expect("reclaim")
            .expect("requeued job");
        assert_eq!(reclaimed.id, id_a);
        assert_eq!(reclaimed.attempts, 2);
        assert_eq!(reclaimed.stage, "extracting");
        assert_eq!(reclaimed.progress, 5);
        let new_token = reclaimed.locked_by.clone().expect("new token");
        assert_ne!(old_token, new_token);
        assert!(complete_job(&pool, &id_a, &old_token, "ingested", None, Some(1))
            .await
            .expect("old token complete")
            .is_none());
        assert!(!update_job_progress(&pool, &id_a, &old_token, "storing", 99)
            .await
            .expect("old token progress"));
        assert!(complete_job(&pool, &id_a, &new_token, "ingested", None, Some(2))
            .await
            .expect("new token complete")
            .is_some());

        cleanup(&pool, &[id_a, id_b]).await;
    }

    #[tokio::test]
    async fn release_job_requeues_without_consuming_attempt_and_is_fenced() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let id = Uuid::new_v4();
        let path = format!("/test/release-{}.md", unique);
        enqueue_job(
            &pool,
            &NewIngestionJob {
                id,
                idempotency_key: None,
                file_path: &path,
                source_path: Some("C:/Test/Release.MD"),
                workspace_root: Some("/test"),
                file_name: "Release.MD",
                file_type: Some("markdown"),
                max_attempts: 1,
            },
        )
        .await
        .expect("enqueue");
        make_due_oldest(&pool, id).await;

        let claimed = claim_next_job(&pool, "release-worker", 60)
            .await
            .expect("claim")
            .expect("due job");
        let token = claimed.locked_by.clone().expect("claim token");
        assert_eq!(claimed.attempts, 1);
        assert!(update_job_progress(&pool, &id, &token, "embedding", 50)
            .await
            .expect("progress"));

        assert!(release_job(&pool, &id, &token, "Worker shut down before completion")
            .await
            .expect("release"));
        let released = get_job(&pool, &id).await.expect("get").expect("row");
        assert_eq!(released.status, "queued");
        assert_eq!(released.stage, "queued");
        assert_eq!(released.progress, 0);
        assert_eq!(released.attempts, 0);
        assert_eq!(
            released.source_path.as_deref(),
            Some("C:/Test/Release.MD")
        );
        assert!(released.locked_by.is_none());
        assert!(released.finished_at.is_none());
        assert_eq!(
            released.error.as_deref(),
            Some("Worker shut down before completion")
        );

        make_due_oldest(&pool, id).await;
        let reclaimed = claim_next_job(&pool, "release-worker", 60)
            .await
            .expect("reclaim")
            .expect("requeued job");
        assert_eq!(reclaimed.id, id);
        assert_eq!(reclaimed.attempts, 1);
        let new_token = reclaimed.locked_by.clone().expect("new token");

        // A stale token cannot release the new attempt.
        assert!(!release_job(&pool, &id, &token, "late release")
            .await
            .expect("fenced release"));
        assert!(release_job(&pool, &id, &new_token, "valid release")
            .await
            .expect("new release"));
        cleanup(&pool, &[id]).await;
    }

    #[tokio::test]
    async fn idempotency_key_is_bound_to_file_path_and_workspace() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let key = format!("bound-key-{}", unique);
        let path_a = format!("/test/key-a-{}.md", unique);
        let path_b = format!("/test/key-b-{}.md", unique);
        let id_a = Uuid::new_v4();
        let (first, created) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: id_a,
                idempotency_key: Some(&key),
                file_path: &path_a,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "key-a.md",
                file_type: Some("markdown"),
                max_attempts: 3,
            },
        )
        .await
        .expect("enqueue first");
        assert!(created);
        assert_eq!(first.id, id_a);

        // Reusing the key for a different file is a conflict, not a silent
        // success for the unrelated first job.
        let id_b = Uuid::new_v4();
        let conflict = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: id_b,
                idempotency_key: Some(&key),
                file_path: &path_b,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "key-b.md",
                file_type: Some("markdown"),
                max_attempts: 3,
            },
        )
        .await
        .expect_err("cross-path key reuse must conflict");
        match conflict {
            EnqueueJobError::IdempotencyKeyConflict {
                key: conflict_key,
                existing_file_path,
                existing_workspace_root,
            } => {
                assert_eq!(conflict_key, key);
                assert_eq!(existing_file_path, path_a);
                assert_eq!(existing_workspace_root.as_deref(), Some("/test"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(get_job(&pool, &id_b).await.expect("get b").is_none());

        // The same path under a different workspace is also a different job
        // identity; reusing the key across workspaces conflicts.
        let conflict_workspace = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                idempotency_key: Some(&key),
                file_path: &path_a,
                source_path: None,
                workspace_root: Some("/test/other"),
                file_name: "key-a.md",
                file_type: Some("markdown"),
                max_attempts: 3,
            },
        )
        .await
        .expect_err("cross-workspace key reuse must conflict");
        assert!(matches!(
            conflict_workspace,
            EnqueueJobError::IdempotencyKeyConflict { .. }
        ));

        // Same key + same path + same workspace stays idempotent.
        let (again, created_again) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                idempotency_key: Some(&key),
                file_path: &path_a,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "key-a.md",
                file_type: Some("markdown"),
                max_attempts: 3,
            },
        )
        .await
        .expect("idempotent retry");
        assert!(!created_again);
        assert_eq!(again.id, id_a);

        cleanup(&pool, &[id_a]).await;
    }

    #[tokio::test]
    async fn rerun_requested_requeues_after_success_with_fresh_budget() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/rerun-{}.md", unique);
        let id = Uuid::new_v4();
        let new = NewIngestionJob {
            id,
            idempotency_key: None,
            file_path: &path,
            source_path: Some("C:/Test/Rerun.MD"),
            workspace_root: Some("/test"),
            file_name: "Rerun.MD",
            file_type: Some("markdown"),
            max_attempts: 2,
        };
        enqueue_job(&pool, &new).await.expect("enqueue");
        make_due_oldest(&pool, id).await;
        let worker = format!("rerun-worker-{}", unique);
        let claimed = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        let token = claimed.locked_by.clone().expect("claim token");
        assert_eq!(claimed.attempts, 1);
        assert!(!claimed.rerun_requested);

        // A second unkeyed enqueue for the same path while the job is running
        // must schedule another pass rather than being dropped.
        let (again, created) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                ..new
            },
        )
        .await
        .expect("enqueue rerun");
        assert!(!created);
        assert_eq!(again.id, id);
        assert!(again.rerun_requested);

        // Finishing the first pass requeues the job instead of marking it
        // succeeded against the now-stale file contents.
        let requeued = complete_job(&pool, &id, &token, "updated", Some(Uuid::new_v4()), Some(4))
            .await
            .expect("complete first pass")
            .expect("updated job");
        assert_eq!(requeued.status, "queued");
        assert_eq!(requeued.stage, "queued");
        assert_eq!(requeued.progress, 0);
        assert_eq!(requeued.attempts, 0);
        assert!(!requeued.rerun_requested);
        assert!(requeued.outcome.is_none());
        assert!(requeued.document_id.is_none());
        assert!(requeued.chunk_count.is_none());
        assert!(requeued.finished_at.is_none());
        assert!(requeued.locked_by.is_none());

        // The fresh pass gets a full retry budget and the original outcome.
        make_due_oldest(&pool, id).await;
        let second = claim_next_job(&pool, &worker, 60)
            .await
            .expect("reclaim")
            .expect("requeued job");
        assert_eq!(second.id, id);
        assert_eq!(second.attempts, 1);
        let token2 = second.locked_by.clone().expect("claim token 2");
        let done = complete_job(&pool, &id, &token2, "ingested", Some(Uuid::new_v4()), Some(5))
            .await
            .expect("complete second pass")
            .expect("completed job");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.stage, "done");
        assert_eq!(done.progress, 100);
        assert_eq!(done.outcome.as_deref(), Some("ingested"));
        assert_eq!(done.chunk_count, Some(5));
        assert!(done.finished_at.is_some());

        cleanup(&pool, &[id]).await;
    }

    #[tokio::test]
    async fn rerun_requested_restores_budget_after_exhausted_failure() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/rerun-fail-{}.md", unique);
        let id = Uuid::new_v4();
        let new = NewIngestionJob {
            id,
            idempotency_key: None,
            file_path: &path,
            source_path: None,
            workspace_root: Some("/test"),
            file_name: "rerun-fail.md",
            file_type: Some("markdown"),
            max_attempts: 1,
        };
        enqueue_job(&pool, &new).await.expect("enqueue");
        make_due_oldest(&pool, id).await;
        let worker = format!("rerun-fail-worker-{}", unique);
        let claimed = claim_next_job(&pool, &worker, 60)
            .await
            .expect("claim")
            .expect("due job");
        let token = claimed.locked_by.clone().expect("claim token");

        let (again, _) = enqueue_job(
            &pool,
            &NewIngestionJob {
                id: Uuid::new_v4(),
                ..new
            },
        )
        .await
        .expect("enqueue rerun");
        assert!(again.rerun_requested);

        // The failing attempt has exhausted its budget, but the newer rerun
        // request earns a fresh queued attempt instead of terminal failure.
        let retried = fail_job_attempt(&pool, &id, &token, "old content failed", 30)
            .await
            .expect("fail attempt")
            .expect("requeued row");
        assert_eq!(retried.status, "queued");
        assert_eq!(retried.stage, "queued");
        assert_eq!(retried.progress, 0);
        assert_eq!(retried.attempts, 0);
        assert!(!retried.rerun_requested);
        assert!(retried.finished_at.is_none());
        assert!(retried.error.as_deref().unwrap_or_default().contains("old content failed"));

        make_due_oldest(&pool, id).await;
        let second = claim_next_job(&pool, &worker, 60)
            .await
            .expect("reclaim")
            .expect("requeued job");
        assert_eq!(second.id, id);
        assert_eq!(second.attempts, 1);
        let token2 = second.locked_by.clone().expect("claim token 2");
        let done = complete_job(&pool, &id, &token2, "ingested", None, Some(2))
            .await
            .expect("complete")
            .expect("completed job");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.error, None);

        cleanup(&pool, &[id]).await;
    }

    #[tokio::test]
    async fn workspace_claims_and_foreign_job_cleanup_are_scoped() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let old_queued_id = Uuid::new_v4();
        let old_running_id = Uuid::new_v4();
        let new_id = Uuid::new_v4();
        let old_queued_path = format!("/test/old-queued-{}.md", unique);
        let old_running_path = format!("/test/old-running-{}.md", unique);
        let new_path = format!("/test/new-{}.md", unique);
        for (id, path, root, name) in [
            (old_queued_id, old_queued_path.as_str(), "/test/old", "old-queued.md"),
            (old_running_id, old_running_path.as_str(), "/test/old", "old-running.md"),
            (new_id, new_path.as_str(), "/test/new", "new.md"),
        ] {
            enqueue_job(
                &pool,
                &NewIngestionJob {
                    id,
                    idempotency_key: None,
                    file_path: path,
                    source_path: None,
                    workspace_root: Some(root),
                    file_name: name,
                    file_type: Some("markdown"),
                    max_attempts: 3,
                },
            )
            .await
            .expect("enqueue");
        }
        make_due_oldest(&pool, old_running_id).await;
        make_due_oldest(&pool, new_id).await;

        // An old-workspace claim ignores the newer workspace job even when it
        // is due earlier.
        let worker = format!("ws-worker-{}", unique);
        let claimed_old = claim_next_job_in_workspace(&pool, &worker, 60, Some("/test/old"))
            .await
            .expect("claim old")
            .expect("old job");
        assert_eq!(claimed_old.id, old_running_id);
        let claimed_new = claim_next_job_in_workspace(&pool, &worker, 60, Some("/test/new"))
            .await
            .expect("claim new")
            .expect("new job");
        assert_eq!(claimed_new.id, new_id);

        // Switching to the new workspace fails both queued and running jobs
        // from the old workspace, leaving the active workspace's job alone.
        let failed = fail_jobs_outside_workspace(&pool, "/test/new")
            .await
            .expect("fail outside workspace");
        assert_eq!(failed, 2);
        for id in [old_queued_id, old_running_id] {
            let job = get_job(&pool, &id).await.expect("get old").expect("row");
            assert_eq!(job.status, "failed");
            assert_eq!(job.stage, "failed");
            assert!(job.finished_at.is_some());
            assert!(job.locked_by.is_none());
            assert!(job
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Workspace changed"));
        }
        let running_new = get_job(&pool, &new_id).await.expect("get new").expect("row");
        assert_eq!(running_new.status, "running");

        let failed_again = fail_jobs_outside_workspace(&pool, "/test/new")
            .await
            .expect("idempotent cleanup");
        assert_eq!(failed_again, 0);

        cleanup(&pool, &[old_queued_id, old_running_id, new_id]).await;
    }

    #[tokio::test]
    async fn terminal_fail_job_is_fenced_by_claim_token() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let path = format!("/test/fail-{}.md", unique);
        let id = Uuid::new_v4();
        enqueue_job(
            &pool,
            &NewIngestionJob {
                id,
                idempotency_key: None,
                file_path: &path,
                source_path: None,
                workspace_root: Some("/test"),
                file_name: "fail.md",
                file_type: Some("markdown"),
                max_attempts: 3,
            },
        )
        .await
        .expect("enqueue");
        make_due_oldest(&pool, id).await;
        let claimed = claim_next_job(&pool, "fail-worker", 60)
            .await
            .expect("claim")
            .expect("due job");
        let token = claimed.locked_by.clone().expect("claim token");

        assert!(!fail_job(&pool, &id, "intruder", "not allowed")
            .await
            .expect("wrong token"));
        assert!(fail_job(&pool, &id, &token, "source escaped workspace")
            .await
            .expect("fail"));
        let failed = get_job(&pool, &id).await.expect("get").expect("row");
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.stage, "failed");
        assert_eq!(
            failed.error.as_deref(),
            Some("source escaped workspace")
        );
        assert!(failed.finished_at.is_some());
        assert!(failed.locked_by.is_none());
        assert!(
            !fail_job(&pool, &id, &token, "second fail")
                .await
                .expect("already terminal")
        );

        cleanup(&pool, &[id]).await;
    }
}
