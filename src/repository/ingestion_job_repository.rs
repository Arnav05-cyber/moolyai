use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::models::ingestion_job::{
    IngestionJob, INGEST_JOB_FAILED, INGEST_JOB_QUEUED, INGEST_STAGE_FAILED,
    INGEST_STAGE_QUEUED,
};

const JOB_COLUMNS: &str = "id, idempotency_key, file_path, source_path, file_name, file_type, status, stage, progress, attempts, max_attempts, outcome, document_id, chunk_count, error, queued_at, started_at, finished_at, updated_at, next_attempt_at, locked_by, locked_at, lease_expires_at";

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
    pub file_name: &'a str,
    pub file_type: Option<&'a str>,
    pub max_attempts: i32,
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
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let sql = format!(
        "SELECT {} FROM ingestion_jobs
         WHERE file_path = $1 AND status IN ('queued', 'running')
         ORDER BY queued_at DESC, id DESC
         LIMIT 1",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(file_path)
        .fetch_optional(&mut *conn)
        .await
}

/// Enqueue a job, honoring idempotency keys and deduplicating active work for
/// the same file path. Returns `(job, created)`.
pub async fn enqueue_job(
    pool: &PgPool,
    new: &NewIngestionJob<'_>,
) -> Result<(IngestionJob, bool), sqlx::Error> {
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
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("ingestion-path:{}", new.file_path))
            .execute(&mut *tx)
            .await?;

        if let Some(key) = key {
            if let Some(job) = fetch_job_by_idempotency_key(&mut *tx, key).await? {
                tx.commit().await?;
                return Ok((job, false));
            }
        }

        // Even with a fresh idempotency key, never create a second active job
        // for the same path; remember the key as an alias when deduplicating.
        if let Some(active) = fetch_active_job_by_path(&mut *tx, new.file_path).await? {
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
                tx.commit().await?;
                return Ok((job, false));
            }
            tx.commit().await?;
            return Ok((active, false));
        }

        let sql = format!(
            "INSERT INTO ingestion_jobs
                (id, idempotency_key, file_path, source_path, file_name, file_type, max_attempts, status, stage, progress, next_attempt_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'queued', 'queued', 0, NOW())
             ON CONFLICT DO NOTHING
             RETURNING {}",
            JOB_COLUMNS
        );
        let inserted = sqlx::query_as::<_, IngestionJob>(&sql)
            .bind(new.id)
            .bind(key)
            .bind(new.file_path)
            .bind(new.source_path)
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
                tx.commit().await?;
                return Ok((job, false));
            }
        }
        if let Some(active) = fetch_active_job_by_path(&mut *tx, new.file_path).await? {
            tx.commit().await?;
            return Ok((active, false));
        }
        tx.commit().await?;
    }

    Err(sqlx::Error::RowNotFound)
}

pub async fn get_job(pool: &PgPool, id: &Uuid) -> Result<Option<IngestionJob>, sqlx::Error> {
    let sql = format!("SELECT {} FROM ingestion_jobs WHERE id = $1", JOB_COLUMNS);
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn get_job_by_idempotency_key(
    pool: &PgPool,
    key: &str,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    fetch_job_by_idempotency_key(&mut conn, key).await
}

pub async fn get_active_job_by_path(
    pool: &PgPool,
    file_path: &str,
) -> Result<Option<IngestionJob>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    fetch_active_job_by_path(&mut conn, file_path).await
}

pub async fn list_jobs(
    pool: &PgPool,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<IngestionJob>, sqlx::Error> {
    let status = status.map(str::trim).filter(|s| !s.is_empty());
    let sql = format!(
        "SELECT {} FROM ingestion_jobs
         WHERE ($1::text IS NULL OR status = $1)
         ORDER BY queued_at DESC, id DESC
         LIMIT $2",
        JOB_COLUMNS
    );
    sqlx::query_as::<_, IngestionJob>(&sql)
        .bind(status)
        .bind(limit.clamp(1, 200))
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
pub async fn claim_next_job(
    pool: &PgPool,
    worker_id: &str,
    lease_secs: u64,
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

pub async fn complete_job(
    pool: &PgPool,
    id: &Uuid,
    claim_token: &str,
    outcome: &str,
    document_id: Option<Uuid>,
    chunk_count: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'succeeded',
             stage = 'done',
             progress = 100,
             outcome = $3,
             document_id = $4,
             chunk_count = $5,
             error = NULL,
             finished_at = NOW(),
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
    )
    .bind(id)
    .bind(claim_token)
    .bind(outcome)
    .bind(document_id)
    .bind(chunk_count)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Record a failed attempt: requeue with exponential backoff
/// (`retry_base_secs * 2^(attempts - 1)`, capped at one hour) while the retry
/// budget remains, otherwise transition to terminal `failed`. The backoff
/// deadline is computed from DB `NOW()` in the same fenced UPDATE so there is
/// no separate read or application-clock skew.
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
         SET status = CASE WHEN attempts < max_attempts THEN $3 ELSE $4 END,
             stage = CASE WHEN attempts < max_attempts THEN $5 ELSE $6 END,
             progress = CASE WHEN attempts < max_attempts THEN 0 ELSE progress END,
             next_attempt_at = CASE
                 WHEN attempts < max_attempts THEN
                     NOW() + make_interval(secs => LEAST($7::double precision * POWER(2, LEAST(GREATEST(attempts - 1, 0), 20)), 3600))
                 ELSE next_attempt_at
             END,
             finished_at = CASE WHEN attempts < max_attempts THEN NULL ELSE NOW() END,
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
             next_attempt_at = NOW(),
             error = 'Worker lease expired before completion',
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE status = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at < NOW()
           AND attempts < max_attempts",
    )
    .execute(pool)
    .await?
    .rows_affected();

    let failed = sqlx::query(
        "UPDATE ingestion_jobs
         SET status = 'failed',
             stage = 'failed',
             finished_at = NOW(),
             error = 'Worker lease expired and retry budget exhausted',
             updated_at = NOW(),
             locked_by = NULL,
             locked_at = NULL,
             lease_expires_at = NULL
         WHERE status = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at < NOW()
           AND attempts >= max_attempts",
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
            file_name: "race.pdf",
            file_type: Some("pdf"),
            max_attempts: 3,
        };
        let new2 = NewIngestionJob {
            id: id2,
            idempotency_key: Some(&key2),
            file_path: &path,
            source_path: None,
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
            assert!(!complete_job(&pool, &claimed.id, bad_token, "ingested", None, Some(3))
                .await
                .expect("intruder complete"));
        }

        let doc_id = Uuid::new_v4();
        assert!(complete_job(&pool, &claimed.id, &token, "updated", Some(doc_id), Some(7))
            .await
            .expect("complete"));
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

        let listed = list_jobs(&pool, Some("succeeded"), 200).await.expect("list");
        assert!(listed.iter().any(|j| j.id == id));
        let failed_list = list_jobs(&pool, Some("failed"), 200).await.expect("list");
        assert!(!failed_list.iter().any(|j| j.id == id));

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
        assert!(!complete_job(&pool, &id, &token, "ingested", None, Some(1))
            .await
            .expect("old token complete"));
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
        assert!(!complete_job(&pool, &id_a, &old_token, "ingested", None, Some(1))
            .await
            .expect("old token complete"));
        assert!(!update_job_progress(&pool, &id_a, &old_token, "storing", 99)
            .await
            .expect("old token progress"));
        assert!(complete_job(&pool, &id_a, &new_token, "ingested", None, Some(2))
            .await
            .expect("new token complete"));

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
}
