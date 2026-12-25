use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::config::AppConfig;
use crate::extractors::SupportedFormat;
use crate::models::ingestion_job::{IngestionJob, INGEST_JOB_FAILED, INGEST_JOB_QUEUED};
use crate::repository::ingestion_job_repository::{self, NewIngestionJob};
use crate::services::document_service::{
    normalize_path_str, DocumentService, IngestPhase, IngestReport,
};

const SHUTDOWN_RELEASE_REASON: &str = "Worker shut down before completion";
const DB_PERSIST_MAX_TRIES: usize = 3;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Progress sink passed to an [`IngestRunner`].
pub trait IngestProgress: Send + Sync {
    fn report<'a>(&'a self, phase: IngestPhase) -> BoxFuture<'a, ()>;
}

/// Pluggable ingestion implementation used by queue workers. The production
/// implementation wraps [`DocumentService`]; tests can use a fake runner.
pub trait IngestRunner: Send + Sync {
    fn ingest<'a>(
        &'a self,
        path: &'a Path,
        progress: &'a dyn IngestProgress,
    ) -> BoxFuture<'a, Result<IngestReport>>;
}

impl IngestRunner for DocumentService {
    fn ingest<'a>(
        &'a self,
        path: &'a Path,
        progress: &'a dyn IngestProgress,
    ) -> BoxFuture<'a, Result<IngestReport>> {
        let progress_ref = progress;
        Box::pin(async move {
            self.ingest_document_with_progress(path, move |phase| {
                let progress_ref = progress_ref;
                async move { progress_ref.report(phase).await }
            })
            .await
        })
    }
}

#[derive(Debug, Clone)]
pub struct IngestionQueueConfig {
    pub workers: usize,
    pub lease_secs: u64,
    pub retry_base_secs: u64,
    pub max_attempts: i32,
    pub poll_interval: Duration,
    pub recovery_interval: Duration,
}

impl IngestionQueueConfig {
    pub fn from_app_config(config: &AppConfig) -> Self {
        Self {
            workers: config.ingest_workers,
            lease_secs: config.ingest_job_lease_secs,
            retry_base_secs: config.ingest_job_retry_base_secs,
            max_attempts: config.ingest_job_max_attempts,
            poll_interval: config.ingest_poll_interval,
            recovery_interval: config.ingest_recovery_interval,
        }
    }
}

struct JobProgressReporter {
    pool: PgPool,
    job_id: Uuid,
    claim_token: String,
}

impl IngestProgress for JobProgressReporter {
    fn report<'a>(&'a self, phase: IngestPhase) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            match ingestion_job_repository::update_job_progress(
                &self.pool,
                &self.job_id,
                &self.claim_token,
                phase.stage(),
                phase.progress(),
            )
            .await
            {
                Ok(true) => {
                    debug!(
                        job_id = %self.job_id,
                        stage = phase.stage(),
                        progress = phase.progress(),
                        "Updated ingestion job progress"
                    );
                }
                Ok(false) => {
                    warn!(
                        job_id = %self.job_id,
                        stage = phase.stage(),
                        "Ignored ingestion job progress because lease was lost"
                    );
                }
                Err(e) => {
                    warn!(
                        job_id = %self.job_id,
                        stage = phase.stage(),
                        error = %e,
                        "Failed to persist ingestion job progress"
                    );
                }
            }
        })
    }
}

/// Durable background ingestion queue backed by PostgreSQL.
#[derive(Clone)]
pub struct IngestionQueue {
    pool: PgPool,
    runner: Arc<dyn IngestRunner>,
    config: IngestionQueueConfig,
    shutdown_tx: Arc<watch::Sender<bool>>,
}

impl IngestionQueue {
    pub fn new(
        pool: PgPool,
        runner: Arc<dyn IngestRunner>,
        config: IngestionQueueConfig,
    ) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            pool,
            runner,
            config,
            shutdown_tx: Arc::new(shutdown_tx),
        }
    }

    pub fn config(&self) -> &IngestionQueueConfig {
        &self.config
    }

    /// Ask worker and recovery loops to stop. In-flight jobs are cancelled and
    /// released back to `queued` without consuming an attempt.
    pub fn shutdown(&self) {
        self.shutdown_tx.send_replace(true);
    }

    fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    /// Enqueue a supported document path. The path is canonicalized so relative
    /// components/symlinks map to one job identity, while the original-cased
    /// canonical path is stored separately for reading on case-sensitive
    /// filesystems. Returns `(job, created)`; idempotency keys and active-path
    /// deduplication are handled by the repository.
    pub async fn enqueue(
        &self,
        path: &Path,
        idempotency_key: Option<&str>,
        max_attempts: Option<i32>,
    ) -> Result<(IngestionJob, bool)> {
        let format = SupportedFormat::from_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unsupported or ignored file: {:?}", path))?;
        let canonical = tokio::fs::canonicalize(path)
            .await
            .with_context(|| format!("Ingestion source path does not exist: {:?}", path))?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .with_context(|| format!("Failed to inspect ingestion source: {:?}", path))?;
        if !metadata.is_file() {
            bail!("Ingestion source is not a regular file: {:?}", path);
        }

        let source_path = display_path(&canonical);
        let normalized = normalize_path_str(&canonical);
        let file_name = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Invalid file name: {:?}", path))?;
        let attempts = max_attempts
            .unwrap_or(self.config.max_attempts)
            .clamp(1, 20);

        let new_job = NewIngestionJob {
            id: Uuid::new_v4(),
            idempotency_key,
            file_path: &normalized,
            source_path: Some(&source_path),
            file_name,
            file_type: Some(format.as_str()),
            max_attempts: attempts,
        };
        let (job, created) = ingestion_job_repository::enqueue_job(&self.pool, &new_job).await?;
        if created {
            info!(job_id = %job.id, file = %normalized, "Enqueued ingestion job");
        } else {
            debug!(
                job_id = %job.id,
                status = %job.status,
                file = %normalized,
                "Reused existing ingestion job"
            );
        }
        Ok((job, created))
    }

    pub async fn get_job(&self, id: &Uuid) -> Result<Option<IngestionJob>> {
        Ok(ingestion_job_repository::get_job(&self.pool, id).await?)
    }

    pub async fn list_jobs(
        &self,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<IngestionJob>> {
        Ok(ingestion_job_repository::list_jobs(&self.pool, status, limit).await?)
    }

    /// Requeue or fail jobs whose worker lease expired.
    pub async fn recover_stale(&self) -> Result<(u64, u64)> {
        let (requeued, failed) = ingestion_job_repository::recover_stale_jobs(&self.pool).await?;
        if requeued > 0 || failed > 0 {
            warn!(
                requeued,
                failed, "Recovered stale ingestion jobs with expired worker leases"
            );
        }
        Ok((requeued, failed))
    }

    /// Spawn the worker pool and stale-lease recovery loop. Handles are returned
    /// so callers can keep them alive for the lifetime of the server process.
    pub fn start(&self) -> Vec<JoinHandle<()>> {
        let mut handles = Vec::new();

        let recovery = self.clone();
        handles.push(tokio::spawn(async move {
            recovery.recovery_loop().await;
        }));

        for index in 0..self.config.workers {
            let worker = self.clone();
            let worker_id = format!("ingest-{}-{}", std::process::id(), index + 1);
            handles.push(tokio::spawn(async move {
                worker.worker_loop(worker_id).await;
            }));
        }

        if self.config.workers == 0 {
            warn!("INGEST_WORKERS=0; ingestion job workers are disabled");
        } else {
            info!(
                workers = self.config.workers,
                lease_secs = self.config.lease_secs,
                max_attempts = self.config.max_attempts,
                "Started ingestion job queue workers"
            );
        }
        handles
    }

    async fn worker_loop(&self, worker_id: String) {
        let mut shutdown = self.shutdown_tx.subscribe();
        loop {
            if *shutdown.borrow() {
                break;
            }
            match self.process_next_job(&worker_id).await {
                Ok(true) => {}
                Ok(false) => {
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown) => break,
                        _ = tokio::time::sleep(self.config.poll_interval) => {}
                    }
                }
                Err(e) => {
                    warn!(
                        worker = %worker_id,
                        error = %format!("{e:#}"),
                        "Ingestion worker iteration failed"
                    );
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown) => break,
                        _ = tokio::time::sleep(self.config.poll_interval) => {}
                    }
                }
            }
        }
        debug!(worker = %worker_id, "Ingestion worker stopped");
    }

    async fn recovery_loop(&self) {
        let mut shutdown = self.shutdown_tx.subscribe();
        if !*shutdown.borrow() {
            if let Err(e) = self.recover_stale().await {
                warn!(error = %format!("{e:#}"), "Initial stale ingestion job recovery failed");
            }
        }
        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown) => break,
                _ = tokio::time::sleep(self.config.recovery_interval) => {
                    if let Err(e) = self.recover_stale().await {
                        warn!(error = %format!("{e:#}"), "Stale ingestion job recovery failed");
                    }
                }
            }
        }
        debug!("Ingestion job recovery loop stopped");
    }

    /// Claim and process at most one due job. Returns whether a job was claimed.
    pub async fn process_next_job(&self, worker_id: &str) -> Result<bool> {
        if self.is_shutting_down() {
            return Ok(false);
        }
        let Some(job) = ingestion_job_repository::claim_next_job(
            &self.pool,
            worker_id,
            self.config.lease_secs,
        )
        .await
        .context("claim next ingestion job")?
        else {
            return Ok(false);
        };

        let claim_token = job
            .locked_by
            .clone()
            .context("claimed ingestion job is missing a claim token")?;
        let source_path = job
            .source_path
            .clone()
            .unwrap_or_else(|| job.file_path.clone());
        info!(
            job_id = %job.id,
            file = %job.file_path,
            attempt = job.attempts,
            max_attempts = job.max_attempts,
            worker = %worker_id,
            "Started ingestion job"
        );

        let (stop_tx, stop_rx) = watch::channel(false);
        let heartbeat = tokio::spawn(run_heartbeat(
            self.pool.clone(),
            job.id,
            claim_token.clone(),
            self.config.lease_secs,
            stop_rx,
        ));
        let reporter = JobProgressReporter {
            pool: self.pool.clone(),
            job_id: job.id,
            claim_token: claim_token.clone(),
        };

        // Run ingestion while listening for shutdown cancellation. The
        // heartbeat stays alive until the terminal/release state is persisted.
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let runner_result: Option<Result<IngestReport>> = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => None,
            res = self.runner.ingest(Path::new(&source_path), &reporter) => Some(res),
        };

        let mut persist_error: Option<anyhow::Error> = None;
        match runner_result {
            None => {
                info!(
                    job_id = %job.id,
                    file = %job.file_path,
                    "Releasing ingestion job back to queue because server is shutting down"
                );
                match retry_sqlx(|| {
                    ingestion_job_repository::release_job(
                        &self.pool,
                        &job.id,
                        &claim_token,
                        SHUTDOWN_RELEASE_REASON,
                    )
                })
                .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            "Ingestion job lease was already lost during shutdown; release was not recorded"
                        );
                    }
                    Err(e) => {
                        error!(
                            job_id = %job.id,
                            file = %job.file_path,
                            error = %e,
                            "Failed to release ingestion job during shutdown"
                        );
                        persist_error = Some(
                            anyhow::Error::new(e).context("release ingestion job on shutdown"),
                        );
                    }
                }
            }
            Some(Ok(report)) => {
                let outcome = report.outcome.as_str();
                let document_id = report.document_id;
                let chunk_count = report.chunk_count;
                match retry_sqlx(|| {
                    ingestion_job_repository::complete_job(
                        &self.pool,
                        &job.id,
                        &claim_token,
                        outcome,
                        document_id,
                        chunk_count,
                    )
                })
                .await
                {
                    Ok(true) => {
                        info!(
                            job_id = %job.id,
                            file = %job.file_path,
                            outcome = outcome,
                            chunks = chunk_count,
                            "Ingestion job succeeded"
                        );
                    }
                    Ok(false) => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            "Ingestion job finished after its lease was lost; result was not recorded"
                        );
                    }
                    Err(e) => {
                        error!(
                            job_id = %job.id,
                            file = %job.file_path,
                            error = %e,
                            "Failed to persist completed ingestion job"
                        );
                        persist_error =
                            Some(anyhow::Error::new(e).context("complete ingestion job"));
                    }
                }
            }
            Some(Err(ingest_error)) => {
                let message = format!("{ingest_error:#}");
                match retry_sqlx(|| {
                    ingestion_job_repository::fail_job_attempt(
                        &self.pool,
                        &job.id,
                        &claim_token,
                        &message,
                        self.config.retry_base_secs,
                    )
                })
                .await
                {
                    Ok(Some(updated)) if updated.status == INGEST_JOB_QUEUED => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            attempt = updated.attempts,
                            max_attempts = updated.max_attempts,
                            next_attempt_at = %updated.next_attempt_at,
                            error = %message,
                            "Ingestion job failed; retry scheduled"
                        );
                    }
                    Ok(Some(updated)) if updated.status == INGEST_JOB_FAILED => {
                        error!(
                            job_id = %job.id,
                            file = %job.file_path,
                            attempts = updated.attempts,
                            error = %message,
                            "Ingestion job permanently failed"
                        );
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            error = %message,
                            "Ingestion job failed after its lease was lost; failure was not recorded"
                        );
                    }
                    Err(e) => {
                        error!(
                            job_id = %job.id,
                            file = %job.file_path,
                            error = %e,
                            original_error = %message,
                            "Failed to persist ingestion job failure"
                        );
                        persist_error =
                            Some(anyhow::Error::new(e).context("record ingestion job failure"));
                    }
                }
            }
        }

        let _ = stop_tx.send(true);
        heartbeat.abort();
        let _ = heartbeat.await;

        if let Some(err) = persist_error {
            return Err(err);
        }
        Ok(true)
    }
}

fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    stripped.to_string()
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            return;
        }
        if *rx.borrow() {
            return;
        }
    }
}

async fn retry_sqlx<T, F, Fut>(mut op: F) -> std::result::Result<T, sqlx::Error>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = std::result::Result<T, sqlx::Error>>,
{
    let mut delay = Duration::from_millis(100);
    for attempt in 1..=DB_PERSIST_MAX_TRIES {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) if attempt == DB_PERSIST_MAX_TRIES => return Err(err),
            Err(err) => {
                warn!(
                    attempt,
                    error = %err,
                    "Ingestion job persistence failed; retrying"
                );
                tokio::time::sleep(delay).await;
                delay = delay.saturating_mul(2);
            }
        }
    }
    unreachable!("persistence retry loop always returns")
}

async fn run_heartbeat(
    pool: PgPool,
    job_id: Uuid,
    claim_token: String,
    lease_secs: u64,
    mut stop_rx: watch::Receiver<bool>,
) {
    let interval_ms = (lease_secs.saturating_mul(1000) / 3).max(500);
    let mut interval = tokio::time::interval(Duration::from_millis(interval_ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await;

    loop {
        tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                match ingestion_job_repository::extend_job_lease(
                    &pool,
                    &job_id,
                    &claim_token,
                    lease_secs,
                )
                .await
                {
                    Ok(true) => {
                        debug!(job_id = %job_id, "Extended ingestion job lease");
                    }
                    Ok(false) => {
                        warn!(job_id = %job_id, "Lost ingestion job lease during heartbeat");
                        break;
                    }
                    Err(e) => {
                        warn!(job_id = %job_id, error = %e, "Failed to extend ingestion job lease");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use sqlx::PgPool;

    use super::*;

    struct FakeRunner {
        result: std::result::Result<IngestReport, String>,
        delay: Duration,
        phases: Arc<Mutex<Vec<IngestPhase>>>,
    }

    impl FakeRunner {
        fn ok(report: IngestReport) -> Self {
            Self {
                result: Ok(report),
                delay: Duration::ZERO,
                phases: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn err(message: &str) -> Self {
            Self {
                result: Err(message.to_string()),
                delay: Duration::ZERO,
                phases: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl IngestRunner for FakeRunner {
        fn ingest<'a>(
            &'a self,
            _path: &'a Path,
            progress: &'a dyn IngestProgress,
        ) -> BoxFuture<'a, Result<IngestReport>> {
            Box::pin(async move {
                for phase in [
                    IngestPhase::Extracting,
                    IngestPhase::Embedding,
                    IngestPhase::Storing,
                ] {
                    progress.report(phase).await;
                    self.phases.lock().expect("phases lock").push(phase);
                }
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                match &self.result {
                    Ok(report) => Ok(report.clone()),
                    Err(message) => anyhow::bail!("{}", message),
                }
            })
        }
    }

    struct TestFile {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TestFile {
        async fn create(extension: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("folio-queue-test-{}", Uuid::new_v4()));
            tokio::fs::create_dir_all(&dir)
                .await
                .expect("create queue test dir");
            let path = dir.join(format!("Note-{}.{}", Uuid::new_v4(), extension));
            tokio::fs::write(&path, b"queue test document")
                .await
                .expect("write queue test file");
            Self { dir, path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        async fn cleanup(self) {
            let _ = tokio::fs::remove_dir_all(&self.dir).await;
        }
    }

    fn ingested_report() -> IngestReport {
        IngestReport {
            outcome: crate::services::document_service::IngestOutcome::Ingested,
            document_id: None,
            chunk_count: None,
        }
    }

    fn base_config() -> IngestionQueueConfig {
        IngestionQueueConfig {
            workers: 0,
            lease_secs: 30,
            retry_base_secs: 30,
            max_attempts: 2,
            poll_interval: Duration::from_millis(50),
            recovery_interval: Duration::from_secs(5),
        }
    }

    async fn test_pool() -> Option<(PgPool, sqlx::Transaction<'static, sqlx::Postgres>)> {
        let Ok(url) = std::env::var("FOLIO_TEST_DATABASE_URL") else {
            eprintln!("skipping ingestion queue DB test (FOLIO_TEST_DATABASE_URL not set)");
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
        sqlx::query(
            "DELETE FROM ingestion_jobs
             WHERE file_path LIKE '/test/%' OR file_path LIKE '%/folio-queue-test-%'",
        )
        .execute(&pool)
        .await
        .expect("clean prior test jobs");
        Some((pool, lock))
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
        .expect("fast-forward job");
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

    #[tokio::test]
    async fn rejects_unsupported_files_before_touching_database() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://user:pass@127.0.0.1:1/unused")
            .expect("lazy pool");
        let queue = IngestionQueue::new(pool, Arc::new(FakeRunner::ok(ingested_report())), base_config());
        let error = queue
            .enqueue(Path::new("/tmp/not-supported.exe"), None, None)
            .await
            .expect_err("unsupported file should fail");
        assert!(error.to_string().contains("Unsupported"), "{error:#}");
    }

    #[tokio::test]
    async fn worker_completes_job_and_persists_progress_outcome() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let unique = Uuid::new_v4();
        let doc_id = Uuid::new_v4();
        let runner = Arc::new(FakeRunner::ok(IngestReport {
            outcome: crate::services::document_service::IngestOutcome::Updated,
            document_id: Some(doc_id),
            chunk_count: Some(4),
        }));
        let phases = runner.phases.clone();
        let queue = IngestionQueue::new(pool.clone(), runner, base_config());
        let file = TestFile::create("MD").await;

        let key = format!("queue-key-{unique}");
        let (job, created) = queue
            .enqueue(file.path(), Some(&key), None)
            .await
            .expect("enqueue");
        assert!(created);
        let source_path = job.source_path.clone().expect("original source path stored");
        assert!(source_path.ends_with(".MD"), "{source_path}");
        assert_eq!(job.file_path, normalize_path_str(Path::new(&source_path)));
        assert_eq!(job.status, "queued");
        make_due_oldest(&pool, job.id).await;

        assert!(queue
            .process_next_job("test-worker")
            .await
            .expect("process job"));

        let done = queue
            .get_job(&job.id)
            .await
            .expect("get job")
            .expect("job row");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.stage, "done");
        assert_eq!(done.progress, 100);
        assert_eq!(done.attempts, 1);
        assert_eq!(done.outcome.as_deref(), Some("updated"));
        assert_eq!(done.document_id, Some(doc_id));
        assert_eq!(done.chunk_count, Some(4));
        assert!(done.error.is_none());
        assert!(done.finished_at.is_some());
        assert!(done.locked_by.is_none());
        assert_eq!(
            *phases.lock().expect("phases lock"),
            vec![
                IngestPhase::Extracting,
                IngestPhase::Embedding,
                IngestPhase::Storing
            ]
        );

        cleanup(&pool, &[job.id]).await;
        file.cleanup().await;
    }

    #[tokio::test]
    async fn worker_retries_then_fails_job_when_budget_is_exhausted() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let queue = IngestionQueue::new(
            pool.clone(),
            Arc::new(FakeRunner::err("simulated extraction failure")),
            base_config(),
        );
        let file = TestFile::create("pdf").await;

        let (job, _) = queue
            .enqueue(file.path(), None, Some(2))
            .await
            .expect("enqueue");
        make_due_oldest(&pool, job.id).await;

        assert!(queue.process_next_job("retry-worker").await.expect("attempt 1"));
        let retried = queue
            .get_job(&job.id)
            .await
            .expect("get job")
            .expect("job row");
        assert_eq!(retried.status, "queued");
        assert_eq!(retried.stage, "queued");
        assert_eq!(retried.progress, 0);
        assert_eq!(retried.attempts, 1);
        assert_eq!(retried.max_attempts, 2);
        assert!(retried
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("simulated extraction failure"));
        assert!(retried.finished_at.is_none());
        assert!(retried.locked_by.is_none());
        assert!(retried.next_attempt_at > chrono::Utc::now() + chrono::Duration::seconds(20));

        // Not due during backoff.
        assert!(!queue
            .process_next_job("retry-worker")
            .await
            .expect("backoff poll"));

        make_due_oldest(&pool, job.id).await;
        assert!(queue.process_next_job("retry-worker").await.expect("attempt 2"));
        let failed = queue
            .get_job(&job.id)
            .await
            .expect("get job")
            .expect("job row");
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.stage, "failed");
        assert_eq!(failed.attempts, 2);
        assert!(failed.finished_at.is_some());
        assert!(failed.locked_by.is_none());

        // Terminal jobs are not claimed again.
        assert!(!queue.process_next_job("retry-worker").await.expect("terminal poll"));
        cleanup(&pool, &[job.id]).await;
        file.cleanup().await;
    }

    #[tokio::test]
    async fn heartbeat_keeps_lease_alive_during_slow_ingestion() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let runner = Arc::new(FakeRunner {
            result: Ok(ingested_report()),
            delay: Duration::from_millis(3500),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let mut config = base_config();
        config.lease_secs = 2;
        let queue = IngestionQueue::new(pool.clone(), runner, config);
        let file = TestFile::create("md").await;

        let (job, _) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue");
        make_due_oldest(&pool, job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move { worker_queue.process_next_job("hb-worker").await });

        // Wait for the claim and remember the original lease deadline.
        let mut initial_lease = None;
        for _ in 0..100 {
            let current = queue.get_job(&job.id).await.expect("get").expect("row");
            if current.status == "running" {
                initial_lease = current.lease_expires_at;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let initial_lease = initial_lease.expect("job claimed with lease");

        // Wait for at least one heartbeat to extend the lease clearly.
        let mut extended = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let current = queue.get_job(&job.id).await.expect("get").expect("row");
            if current.lease_expires_at.is_some_and(|lease| {
                lease > initial_lease + chrono::Duration::milliseconds(500)
            }) {
                extended = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(extended, "heartbeat should extend the job lease");

        // Move past the original lease deadline and verify recovery leaves the
        // heartbeated job running.
        let now = chrono::Utc::now();
        if now <= initial_lease + chrono::Duration::milliseconds(100) {
            let wait_ms = (initial_lease - now).num_milliseconds().max(0) as u64 + 100;
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }
        queue.recover_stale().await.expect("recover stale");
        let mid = queue.get_job(&job.id).await.expect("get").expect("row");
        assert_eq!(mid.status, "running", "heartbeat should keep the lease alive");

        assert!(task.await.expect("join worker task").expect("process job"));
        let done = queue.get_job(&job.id).await.expect("get").expect("row");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.attempts, 1);

        cleanup(&pool, &[job.id]).await;
        file.cleanup().await;
    }

    #[tokio::test]
    async fn shutdown_releases_inflight_job_without_consuming_attempt() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let runner = Arc::new(FakeRunner {
            result: Ok(ingested_report()),
            delay: Duration::from_secs(5),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let queue = IngestionQueue::new(pool.clone(), runner, base_config());
        let file = TestFile::create("md").await;
        let (job, _) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue");
        make_due_oldest(&pool, job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move { worker_queue.process_next_job("shutdown-worker").await });

        let mut running = false;
        for _ in 0..100 {
            let current = queue.get_job(&job.id).await.expect("get").expect("row");
            if current.status == "running" {
                running = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(running, "job should be claimed before shutdown");

        queue.shutdown();
        let processed = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("shutdown should cancel in-flight ingestion")
            .expect("join worker task")
            .expect("process job");
        assert!(processed);

        let released = queue.get_job(&job.id).await.expect("get").expect("row");
        assert_eq!(released.status, "queued");
        assert_eq!(released.stage, "queued");
        assert_eq!(released.progress, 0);
        assert_eq!(released.attempts, 0);
        assert!(released.locked_by.is_none());
        assert!(released
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("shut down"));

        // A shut-down queue stops claiming new work.
        assert!(!queue
            .process_next_job("shutdown-worker")
            .await
            .expect("post-shutdown poll"));

        cleanup(&pool, &[job.id]).await;
        file.cleanup().await;
    }
}
