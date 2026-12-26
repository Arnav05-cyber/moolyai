use std::fmt;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::actions::guard::{is_within_root, strip_windows_prefix, BACKUP_DIR_NAME};
use crate::config::AppConfig;
use crate::extractors::SupportedFormat;
use crate::models::ingestion_job::{
    IngestionJob, INGEST_JOB_FAILED, INGEST_JOB_QUEUED, INGEST_JOB_SUCCEEDED,
};
use crate::repository::ingestion_job_repository::{self, EnqueueJobError, NewIngestionJob};
use crate::services::document_service::{
    normalize_path_str, DocumentService, IngestPhase, IngestReport,
};

const SHUTDOWN_RELEASE_REASON: &str = "Worker shut down before completion";
const DB_PERSIST_MAX_TRIES: usize = 3;

/// Maximum accepted idempotency-key length in bytes. Keys are stored in
/// TEXT unique/primary-key indexes, so unbounded keys can exceed PostgreSQL's
/// B-tree entry size and surface as server errors instead of validation errors.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 255;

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

/// Typed enqueue failures so HTTP callers can map validation, sandbox,
/// workspace-race, and idempotency conflicts to the right status codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueueFailure {
    UnsupportedFormat(String),
    SourceNotFound(String),
    SourceNotRegularFile(String),
    SourceOutsideWorkspace(String),
    BackupPathBlocked(String),
    WorkspaceChanged,
    InvalidIdempotencyKey,
    IdempotencyKeyConflict,
}

impl fmt::Display for EnqueueFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnqueueFailure::UnsupportedFormat(path) => {
                write!(f, "Unsupported or ignored file: {}", path)
            }
            EnqueueFailure::SourceNotFound(path) => {
                write!(f, "Ingestion source does not exist: {}", path)
            }
            EnqueueFailure::SourceNotRegularFile(path) => {
                write!(f, "Ingestion source is not a regular file: {}", path)
            }
            EnqueueFailure::SourceOutsideWorkspace(path) => {
                write!(f, "Ingestion source resolves outside the active workspace: {}", path)
            }
            EnqueueFailure::BackupPathBlocked(path) => {
                write!(f, "Access to '{}' is prohibited: {}", BACKUP_DIR_NAME, path)
            }
            EnqueueFailure::WorkspaceChanged => {
                write!(f, "Workspace changed while enqueueing; retry in the new workspace")
            }
            EnqueueFailure::InvalidIdempotencyKey => {
                write!(
                    f,
                    "idempotency_key must be at most {} bytes",
                    MAX_IDEMPOTENCY_KEY_BYTES
                )
            }
            EnqueueFailure::IdempotencyKeyConflict => {
                write!(
                    f,
                    "Idempotency key is already bound to a different file or workspace; use a new key"
                )
            }
        }
    }
}

impl std::error::Error for EnqueueFailure {}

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

enum IngestInterrupt {
    Shutdown,
    WorkspaceChanged,
}

/// Durable background ingestion queue backed by PostgreSQL.
#[derive(Clone)]
pub struct IngestionQueue {
    pool: PgPool,
    runner: Arc<dyn IngestRunner>,
    config: IngestionQueueConfig,
    shutdown_tx: Arc<watch::Sender<bool>>,
    /// Canonical active workspace root. Workers only claim jobs belonging to
    /// this root, and workspace changes cancel in-flight ingestion.
    workspace_tx: Arc<watch::Sender<PathBuf>>,
}

impl IngestionQueue {
    pub fn new(
        pool: PgPool,
        runner: Arc<dyn IngestRunner>,
        config: IngestionQueueConfig,
        workspace_root: PathBuf,
    ) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        let canonical_root =
            std::fs::canonicalize(&workspace_root).unwrap_or(workspace_root);
        let (workspace_tx, _) = watch::channel(canonical_root);
        Self {
            pool,
            runner,
            config,
            shutdown_tx: Arc::new(shutdown_tx),
            workspace_tx: Arc::new(workspace_tx),
        }
    }

    /// Ask worker and recovery loops to stop. In-flight jobs are cancelled and
    /// released back to `queued` without consuming an attempt.
    pub fn shutdown(&self) {
        self.shutdown_tx.send_replace(true);
    }

    fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    fn current_workspace(&self) -> PathBuf {
        self.workspace_tx.borrow().clone()
    }

    fn current_workspace_norm(&self) -> String {
        normalize_path_str(&self.current_workspace())
    }

    /// Switch the active workspace: bump the workspace watch (cancelling
    /// in-flight workers) and fail queued/running jobs from the old workspace.
    /// Returns the number of foreign jobs failed by the database cleanup.
    pub async fn switch_workspace(&self, new_root: &Path) -> Result<u64> {
        let canonical = std::fs::canonicalize(new_root).with_context(|| {
            format!("Failed to canonicalize new workspace root {:?}", new_root)
        })?;
        let new_norm = normalize_path_str(&canonical);
        if new_norm == self.current_workspace_norm() {
            // Same workspace: keep current jobs/in-flight work intact.
            return Ok(0);
        }
        self.workspace_tx.send_replace(canonical);
        let failed = ingestion_job_repository::fail_jobs_outside_workspace(&self.pool, &new_norm)
            .await
            .context("fail ingestion jobs outside the new workspace")?;
        if failed > 0 {
            warn!(
                failed,
                workspace_root = %new_norm,
                "Failed queued/running ingestion jobs from a previous workspace"
            );
        }
        Ok(failed)
    }

    /// Fail queued/running jobs whose workspace root differs from the active
    /// workspace (e.g. jobs persisted before startup in a different folder).
    pub async fn purge_foreign_jobs(&self) -> Result<u64> {
        let workspace_norm = self.current_workspace_norm();
        let failed = ingestion_job_repository::fail_jobs_outside_workspace(&self.pool, &workspace_norm)
            .await
            .context("fail ingestion jobs outside active workspace")?;
        if failed > 0 {
            warn!(
                failed,
                workspace_root = %workspace_norm,
                "Failed ingestion jobs belonging to a different workspace"
            );
        }
        Ok(failed)
    }

    /// Enqueue a supported document path inside the active workspace. The
    /// path is canonicalized and checked for containment before touching the
    /// database, so workspace escapes/symlink swaps between validation and
    /// enqueue are rejected. Returns `(job, created)`; idempotency keys are
    /// bound to the requested path and workspace, and active work for the same
    /// path/workspace is either reused (queued) or marked for a rerun (running).
    pub async fn enqueue(
        &self,
        path: &Path,
        idempotency_key: Option<&str>,
        max_attempts: Option<i32>,
    ) -> Result<(IngestionJob, bool)> {
        let key = idempotency_key.map(str::trim).filter(|k| !k.is_empty());
        if let Some(key) = key {
            if key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
                return Err(anyhow::Error::new(EnqueueFailure::InvalidIdempotencyKey));
            }
        }

        if path_has_backup_component(path) {
            return Err(anyhow::Error::new(EnqueueFailure::BackupPathBlocked(
                format!("{:?}", path),
            )));
        }

        SupportedFormat::from_path(path).ok_or_else(|| {
            anyhow::Error::new(EnqueueFailure::UnsupportedFormat(format!("{:?}", path)))
        })?;

        let workspace_root = self.current_workspace();
        let canonical = tokio::fs::canonicalize(path).await.map_err(|_| {
            anyhow::Error::new(EnqueueFailure::SourceNotFound(format!("{:?}", path)))
        })?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .with_context(|| format!("Failed to inspect ingestion source: {:?}", path))?;
        if !metadata.is_file() {
            return Err(anyhow::Error::new(EnqueueFailure::SourceNotRegularFile(
                format!("{:?}", path),
            )));
        }
        if !is_within_root(&canonical, &workspace_root) {
            return Err(anyhow::Error::new(EnqueueFailure::SourceOutsideWorkspace(
                format!("{:?}", path),
            )));
        }
        if is_backup_path(&workspace_root, &canonical) {
            return Err(anyhow::Error::new(EnqueueFailure::BackupPathBlocked(
                format!("{:?}", path),
            )));
        }
        let format = SupportedFormat::from_path(&canonical).ok_or_else(|| {
            anyhow::Error::new(EnqueueFailure::UnsupportedFormat(format!("{:?}", path)))
        })?;

        let workspace_norm = normalize_path_str(&workspace_root);
        let source_path = display_path(&canonical);
        let normalized = normalize_path_str(&canonical);
        let file_name = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Invalid file name: {:?}", path))?
            .to_string();
        let attempts = max_attempts
            .unwrap_or(self.config.max_attempts)
            .clamp(1, 20);

        let new_job = NewIngestionJob {
            id: Uuid::new_v4(),
            idempotency_key: key,
            file_path: &normalized,
            source_path: Some(&source_path),
            workspace_root: Some(&workspace_norm),
            file_name: &file_name,
            file_type: Some(format.as_str()),
            max_attempts: attempts,
        };
        let result = ingestion_job_repository::enqueue_job(&self.pool, &new_job).await;
        let (job, created) = match result {
            Ok(value) => value,
            Err(EnqueueJobError::IdempotencyKeyConflict {
                key: conflict_key,
                existing_file_path,
                existing_workspace_root,
            }) => {
                warn!(
                    key_bytes = conflict_key.len(),
                    existing_file_path,
                    existing_workspace_root = ?existing_workspace_root,
                    requested_file_path = %normalized,
                    "Rejected idempotency key reuse across files or workspaces"
                );
                return Err(anyhow::Error::new(EnqueueFailure::IdempotencyKeyConflict));
            }
            Err(EnqueueJobError::Database(err)) => {
                return Err(
                    anyhow::Error::new(err).context("enqueue ingestion job")
                );
            }
        };

        // Guard against a workspace switch racing the enqueue: do not leave a
        // freshly queued job for the old workspace behind.
        if self.current_workspace_norm() != workspace_norm
            || job.workspace_root.as_deref() != Some(workspace_norm.as_str())
            || job.file_path != normalized
        {
            if created {
                let _ = ingestion_job_repository::fail_queued_job(
                    &self.pool,
                    &job.id,
                    "Workspace changed during enqueue",
                )
                .await;
            }
            return Err(anyhow::Error::new(EnqueueFailure::WorkspaceChanged));
        }

        if created {
            info!(job_id = %job.id, file = %normalized, "Enqueued ingestion job");
        } else {
            debug!(
                job_id = %job.id,
                status = %job.status,
                rerun_requested = job.rerun_requested,
                file = %normalized,
                "Reused existing ingestion job"
            );
        }
        Ok((job, created))
    }

    /// Fetch a job by id, scoped to the active workspace.
    pub async fn get_job(&self, id: &Uuid) -> Result<Option<IngestionJob>> {
        let job = ingestion_job_repository::get_job(&self.pool, id).await?;
        let workspace_norm = self.current_workspace_norm();
        Ok(job.filter(|job| job.workspace_root.as_deref() == Some(workspace_norm.as_str())))
    }

    /// List ingestion jobs in the active workspace, newest queued first,
    /// optionally filtered by status.
    pub async fn list_jobs(
        &self,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<IngestionJob>> {
        let workspace_norm = self.current_workspace_norm();
        Ok(ingestion_job_repository::list_jobs(
            &self.pool,
            status,
            limit,
            Some(&workspace_norm),
        )
        .await?)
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
            if let Err(e) = self.purge_foreign_jobs().await {
                warn!(error = %format!("{e:#}"), "Initial foreign ingestion job cleanup failed");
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
                    if let Err(e) = self.purge_foreign_jobs().await {
                        warn!(error = %format!("{e:#}"), "Foreign ingestion job cleanup failed");
                    }
                }
            }
        }
        debug!("Ingestion job recovery loop stopped");
    }

    /// Claim and process at most one due job for the active workspace. Returns
    /// whether a job was claimed.
    pub async fn process_next_job(&self, worker_id: &str) -> Result<bool> {
        if self.is_shutting_down() {
            return Ok(false);
        }
        let mut workspace_rx = self.workspace_tx.subscribe();
        let workspace = workspace_rx.borrow().clone();
        let workspace_norm = normalize_path_str(&workspace);
        let Some(job) = ingestion_job_repository::claim_next_job_in_workspace(
            &self.pool,
            worker_id,
            self.config.lease_secs,
            Some(&workspace_norm),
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

        // The workspace can switch between the claim and processing. Fail the
        // job terminally instead of reading a file from the old workspace.
        if self.current_workspace_norm() != workspace_norm
            || job.workspace_root.as_deref() != Some(workspace_norm.as_str())
        {
            info!(
                job_id = %job.id,
                file = %job.file_path,
                "Failing ingestion job because the active workspace changed before it started"
            );
            retry_sqlx(|| {
                ingestion_job_repository::fail_job(
                    &self.pool,
                    &job.id,
                    &claim_token,
                    "Workspace changed before job started",
                )
            })
            .await
            .map_err(|e| {
                anyhow::Error::new(e).context("fail ingestion job after workspace change")
            })?;
            return Ok(true);
        }

        let source_path = job
            .source_path
            .clone()
            .unwrap_or_else(|| job.file_path.clone());
        // Re-resolve immediately before reading so a symlink swap after
        // enqueue cannot redirect ingestion outside the active workspace.
        let canonical_source = match tokio::fs::canonicalize(&source_path).await {
            Ok(path) => path,
            Err(e) => {
                let reason = format!(
                    "Ingestion source could not be resolved before reading: {}: {}",
                    source_path, e
                );
                warn!(
                    job_id = %job.id,
                    file = %job.file_path,
                    error = %e,
                    "Failing ingestion job whose source cannot be resolved"
                );
                retry_sqlx(|| {
                    ingestion_job_repository::fail_job(
                        &self.pool,
                        &job.id,
                        &claim_token,
                        &reason,
                    )
                })
                .await
                .map_err(|err| {
                    anyhow::Error::new(err).context("fail ingestion job with missing source")
                })?;
                return Ok(true);
            }
        };
        if !is_within_root(&canonical_source, &workspace)
            || is_backup_path(&workspace, &canonical_source)
        {
            let reason = "Refusing ingestion: source resolves outside the active workspace";
            warn!(
                job_id = %job.id,
                file = %job.file_path,
                source = ?canonical_source,
                "Refusing ingestion job whose source resolves outside the active workspace"
            );
            retry_sqlx(|| {
                ingestion_job_repository::fail_job(
                    &self.pool,
                    &job.id,
                    &claim_token,
                    reason,
                )
            })
            .await
            .map_err(|err| {
                anyhow::Error::new(err).context("fail ingestion job outside workspace")
            })?;
            return Ok(true);
        }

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

        // Run ingestion while listening for shutdown or a workspace switch.
        // The heartbeat stays alive until the terminal/release state is persisted.
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let runner_result: std::result::Result<
            Result<IngestReport>,
            IngestInterrupt,
        > = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => Err(IngestInterrupt::Shutdown),
            _ = wait_for_workspace_change(&mut workspace_rx, &workspace) => {
                Err(IngestInterrupt::WorkspaceChanged)
            }
            res = self.runner.ingest(&canonical_source, &reporter) => Ok(res),
        };

        let mut persist_error: Option<anyhow::Error> = None;
        match runner_result {
            Err(IngestInterrupt::Shutdown) => {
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
            Err(IngestInterrupt::WorkspaceChanged) => {
                info!(
                    job_id = %job.id,
                    file = %job.file_path,
                    "Failing ingestion job because the active workspace changed while it was running"
                );
                match retry_sqlx(|| {
                    ingestion_job_repository::fail_job(
                        &self.pool,
                        &job.id,
                        &claim_token,
                        "Workspace changed while ingestion was running",
                    )
                })
                .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            "Ingestion job lease was already lost after workspace change"
                        );
                    }
                    Err(e) => {
                        error!(
                            job_id = %job.id,
                            file = %job.file_path,
                            error = %e,
                            "Failed to fail ingestion job after workspace change"
                        );
                        persist_error = Some(
                            anyhow::Error::new(e)
                                .context("fail ingestion job after workspace change"),
                        );
                    }
                }
            }
            Ok(Ok(report)) => {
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
                    Ok(Some(updated)) if updated.status == INGEST_JOB_QUEUED => {
                        info!(
                            job_id = %job.id,
                            file = %job.file_path,
                            outcome = outcome,
                            chunks = chunk_count,
                            "Requeued ingestion job because a newer request arrived while it was running"
                        );
                    }
                    Ok(Some(updated)) if updated.status == INGEST_JOB_SUCCEEDED => {
                        info!(
                            job_id = %job.id,
                            file = %job.file_path,
                            outcome = outcome,
                            chunks = chunk_count,
                            "Ingestion job succeeded"
                        );
                    }
                    Ok(Some(updated)) => {
                        warn!(
                            job_id = %job.id,
                            file = %job.file_path,
                            status = %updated.status,
                            "Completed ingestion job with unexpected status"
                        );
                    }
                    Ok(None) => {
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
            Ok(Err(ingest_error)) => {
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
                        if updated.attempts == 0 {
                            info!(
                                job_id = %job.id,
                                file = %job.file_path,
                                error = %message,
                                "Requeued ingestion job with a fresh retry budget because a newer request arrived"
                            );
                        } else {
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

fn path_has_backup_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(name)
                if name
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(BACKUP_DIR_NAME))
        )
    })
}

fn is_backup_path(root: &Path, canonical_target: &Path) -> bool {
    let root = strip_windows_prefix(root);
    let target = strip_windows_prefix(canonical_target);
    let rel = target.strip_prefix(&root).unwrap_or(&target);
    rel.components().any(|component| {
        matches!(
            component,
            Component::Normal(name)
                if name
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(BACKUP_DIR_NAME))
        )
    })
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

async fn wait_for_workspace_change(rx: &mut watch::Receiver<PathBuf>, original: &Path) {
    let original = normalize_path_str(original);
    loop {
        if normalize_path_str(&rx.borrow()) != original {
            return;
        }
        if rx.changed().await.is_err() {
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
            Self::create_in_workspace(extension).await
        }

        async fn create_in_workspace(extension: &str) -> Self {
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

        async fn create_sibling(&self, name: &str, contents: &[u8]) -> PathBuf {
            let path = self.dir.join(name);
            tokio::fs::write(&path, contents)
                .await
                .expect("write sibling file");
            path
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn root(&self) -> &Path {
            &self.dir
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

    fn updated_report() -> IngestReport {
        IngestReport {
            outcome: crate::services::document_service::IngestOutcome::Updated,
            document_id: Some(Uuid::new_v4()),
            chunk_count: Some(4),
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
        let queue = IngestionQueue::new(
            pool,
            Arc::new(FakeRunner::ok(ingested_report())),
            base_config(),
            std::env::temp_dir(),
        );
        let error = queue
            .enqueue(Path::new("/tmp/not-supported.exe"), None, None)
            .await
            .expect_err("unsupported file should fail");
        assert!(error.to_string().contains("Unsupported"), "{error:#}");
        assert!(matches!(
            error.downcast_ref::<EnqueueFailure>(),
            Some(EnqueueFailure::UnsupportedFormat(_))
        ));
    }

    #[tokio::test]
    async fn enqueue_rejects_outside_workspace_backup_and_idempotency_abuse() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let file_a = TestFile::create("md").await;
        let file_b = TestFile::create("md").await;
        let queue = IngestionQueue::new(
            pool.clone(),
            Arc::new(FakeRunner::ok(ingested_report())),
            base_config(),
            file_a.root().to_path_buf(),
        );

        // Source outside the active workspace.
        let outside = queue
            .enqueue(file_b.path(), None, None)
            .await
            .expect_err("outside workspace should fail");
        assert!(matches!(
            outside.downcast_ref::<EnqueueFailure>(),
            Some(EnqueueFailure::SourceOutsideWorkspace(_))
        ));

        // Backup directory is blocked even inside the workspace.
        let backup_dir = file_a.root().join(BACKUP_DIR_NAME);
        tokio::fs::create_dir_all(&backup_dir)
            .await
            .expect("create backup dir");
        let backup_file = backup_dir.join("secret.md");
        tokio::fs::write(&backup_file, b"secret")
            .await
            .expect("write backup file");
        let blocked = queue
            .enqueue(&backup_file, None, None)
            .await
            .expect_err("backup path should be blocked");
        assert!(
            matches!(
                blocked.downcast_ref::<EnqueueFailure>(),
                Some(EnqueueFailure::BackupPathBlocked(_))
            ),
            "unexpected backup enqueue error: {blocked:#} / {blocked:?}"
        );

        // Overlong idempotency key is rejected before touching the database.
        let long_key = "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES + 1);
        let too_long = queue
            .enqueue(file_a.path(), Some(&long_key), None)
            .await
            .expect_err("overlong key should fail");
        assert!(matches!(
            too_long.downcast_ref::<EnqueueFailure>(),
            Some(EnqueueFailure::InvalidIdempotencyKey)
        ));

        // Key reuse across paths inside the same workspace is a conflict.
        let unique = Uuid::new_v4();
        let key = format!("conflict-key-{}", unique);
        let (first, created) = queue
            .enqueue(file_a.path(), Some(&key), None)
            .await
            .expect("enqueue first keyed file");
        assert!(created);
        let sibling = file_a.create_sibling("Sibling.MD", b"other").await;
        let conflict = queue
            .enqueue(&sibling, Some(&key), None)
            .await
            .expect_err("key reuse across paths should conflict");
        assert!(matches!(
            conflict.downcast_ref::<EnqueueFailure>(),
            Some(EnqueueFailure::IdempotencyKeyConflict)
        ));

        cleanup(&pool, &[first.id]).await;
        file_a.cleanup().await;
        file_b.cleanup().await;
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
        let file = TestFile::create("MD").await;
        let queue = IngestionQueue::new(
            pool.clone(),
            runner,
            base_config(),
            file.root().to_path_buf(),
        );

        let key = format!("queue-key-{unique}");
        let (job, created) = queue
            .enqueue(file.path(), Some(&key), None)
            .await
            .expect("enqueue");
        assert!(created);
        let source_path = job.source_path.clone().expect("original source path stored");
        assert!(source_path.ends_with(".MD"), "{source_path}");
        assert_eq!(job.file_path, normalize_path_str(Path::new(&source_path)));
        assert_eq!(job.workspace_root, Some(normalize_path_str(file.root())));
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
        let file = TestFile::create("pdf").await;
        let queue = IngestionQueue::new(
            pool.clone(),
            Arc::new(FakeRunner::err("simulated extraction failure")),
            base_config(),
            file.root().to_path_buf(),
        );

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
    async fn rerun_request_while_running_causes_second_pass() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let file = TestFile::create("md").await;
        let runner = Arc::new(FakeRunner {
            result: Ok(updated_report()),
            delay: Duration::from_millis(1000),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let queue = IngestionQueue::new(
            pool.clone(),
            runner,
            base_config(),
            file.root().to_path_buf(),
        );
        let (job, created) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue");
        assert!(created);
        make_due_oldest(&pool, job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move {
            worker_queue.process_next_job("rerun-worker").await
        });

        // Wait until the job is running, then submit a newer request for the
        // same file (e.g. a panel save or overwrite while embeddings run).
        let mut running = false;
        for _ in 0..100 {
            let current = queue
                .get_job(&job.id)
                .await
                .expect("get")
                .expect("row");
            if current.status == "running" {
                running = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(running, "job should be claimed");
        let (again, created_again) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue rerun");
        assert!(!created_again);
        assert_eq!(again.id, job.id);
        assert!(again.rerun_requested);

        assert!(task.await.expect("join worker").expect("first pass"));
        let requeued = queue
            .get_job(&job.id)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(requeued.status, "queued");
        assert_eq!(requeued.attempts, 0);
        assert_eq!(requeued.progress, 0);
        assert!(requeued.finished_at.is_none());

        // The second pass runs against the fresh retry budget and succeeds.
        assert!(queue
            .process_next_job("rerun-worker")
            .await
            .expect("second pass"));
        let done = queue
            .get_job(&job.id)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(done.status, "succeeded");
        assert_eq!(done.attempts, 1);
        assert_eq!(done.progress, 100);

        cleanup(&pool, &[job.id]).await;
        file.cleanup().await;
    }

    #[tokio::test]
    async fn workspace_switch_cancels_running_job_and_scopes_queue() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let old_file = TestFile::create("md").await;
        let new_workspace = TestFile::create("md").await;
        let runner = Arc::new(FakeRunner {
            result: Ok(ingested_report()),
            delay: Duration::from_millis(1000),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let queue = IngestionQueue::new(
            pool.clone(),
            runner,
            base_config(),
            old_file.root().to_path_buf(),
        );
        let (old_job, _) = queue
            .enqueue(old_file.path(), None, None)
            .await
            .expect("enqueue old");
        make_due_oldest(&pool, old_job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move {
            worker_queue.process_next_job("workspace-worker").await
        });
        let mut running = false;
        for _ in 0..100 {
            let current = queue
                .get_job(&old_job.id)
                .await
                .expect("get")
                .expect("row");
            if current.status == "running" {
                running = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(running, "old job should be running before switch");

        queue
            .switch_workspace(new_workspace.root())
            .await
            .expect("switch workspace");
        let processed = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("workspace switch should cancel in-flight ingestion")
            .expect("join worker")
            .expect("process result");
        assert!(processed);

        // The old job is failed, not completed/requeued, and is hidden from
        // the active-workspace API.
        let raw_old = ingestion_job_repository::get_job(&pool, &old_job.id)
            .await
            .expect("get old")
            .expect("row");
        assert_eq!(raw_old.status, "failed");
        assert_eq!(raw_old.stage, "failed");
        assert!(raw_old.finished_at.is_some());
        assert!(raw_old.locked_by.is_none());
        assert!(raw_old
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Workspace changed"));
        assert!(queue.get_job(&old_job.id).await.expect("scoped get").is_none());
        assert!(queue
            .list_jobs(None, 50)
            .await
            .expect("scoped list")
            .iter()
            .all(|job| job.id != old_job.id));

        // Old-workspace paths cannot be enqueued into the new workspace.
        let outside = queue
            .enqueue(old_file.path(), None, None)
            .await
            .expect_err("old workspace path should be rejected");
        assert!(matches!(
            outside.downcast_ref::<EnqueueFailure>(),
            Some(EnqueueFailure::SourceOutsideWorkspace(_))
        ));

        // Jobs inside the new workspace work normally.
        let (new_job, created) = queue
            .enqueue(new_workspace.path(), None, None)
            .await
            .expect("enqueue new");
        assert!(created);
        assert_eq!(
            new_job.workspace_root.as_deref(),
            Some(normalize_path_str(new_workspace.root()).as_str())
        );
        make_due_oldest(&pool, new_job.id).await;
        assert!(queue
            .process_next_job("workspace-worker")
            .await
            .expect("process new"));
        let done = queue
            .get_job(&new_job.id)
            .await
            .expect("get new")
            .expect("row");
        assert_eq!(done.status, "succeeded");

        cleanup(&pool, &[old_job.id, new_job.id]).await;
        old_file.cleanup().await;
        new_workspace.cleanup().await;
    }

    #[tokio::test]
    async fn heartbeat_keeps_lease_alive_during_slow_ingestion() {
        let Some((pool, _lock)) = test_pool().await else {
            return;
        };
        let file = TestFile::create("md").await;
        let runner = Arc::new(FakeRunner {
            result: Ok(ingested_report()),
            delay: Duration::from_millis(3500),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let mut config = base_config();
        config.lease_secs = 2;
        let queue = IngestionQueue::new(
            pool.clone(),
            runner,
            config,
            file.root().to_path_buf(),
        );

        let (job, _) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue");
        make_due_oldest(&pool, job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move {
            worker_queue.process_next_job("hb-worker").await
        });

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
        let file = TestFile::create("md").await;
        let runner = Arc::new(FakeRunner {
            result: Ok(ingested_report()),
            delay: Duration::from_secs(5),
            phases: Arc::new(Mutex::new(Vec::new())),
        });
        let queue = IngestionQueue::new(
            pool.clone(),
            runner,
            base_config(),
            file.root().to_path_buf(),
        );
        let (job, _) = queue
            .enqueue(file.path(), None, None)
            .await
            .expect("enqueue");
        make_due_oldest(&pool, job.id).await;

        let worker_queue = queue.clone();
        let task = tokio::spawn(async move {
            worker_queue.process_next_job("shutdown-worker").await
        });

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
