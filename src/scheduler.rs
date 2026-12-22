use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::{info, warn};
use uuid::Uuid;

use std::sync::Arc;

use crate::actions::backup::BackupManager;
use crate::actions::confirm::AutoConfirmationHandler;
use crate::actions::guard::WorkspaceGuard;
use crate::actions::ActionService;
use crate::runtime::RuntimeState;
use crate::services::chat_service::ChatService;
use crate::services::document_service::DocumentService;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ReportSchedule {
    pub id: Uuid,
    pub name: String,
    pub prompt: String,
    pub interval_minutes: i32,
    pub output_path: String,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub next_run_at: DateTime<Utc>,
    pub last_status: Option<String>,
    pub last_output_path: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub async fn list_schedules(pool: &PgPool) -> Result<Vec<ReportSchedule>, sqlx::Error> {
    sqlx::query_as::<_, ReportSchedule>(
        "SELECT id, name, prompt, interval_minutes, output_path, enabled, last_run_at,
                next_run_at, last_status, last_output_path, created_at
         FROM report_schedules ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
}

pub async fn create_schedule(
    pool: &PgPool,
    name: &str,
    prompt: &str,
    interval_minutes: i32,
    output_path: &str,
    enabled: bool,
) -> Result<ReportSchedule, sqlx::Error> {
    let interval = interval_minutes.clamp(1, 60 * 24 * 30);
    let next_run = Utc::now() + chrono::Duration::minutes(interval as i64);
    sqlx::query_as::<_, ReportSchedule>(
        "INSERT INTO report_schedules
            (id, name, prompt, interval_minutes, output_path, enabled, next_run_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id, name, prompt, interval_minutes, output_path, enabled, last_run_at,
                   next_run_at, last_status, last_output_path, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(prompt)
    .bind(interval)
    .bind(output_path)
    .bind(enabled)
    .bind(next_run)
    .fetch_one(pool)
    .await
}

pub async fn set_schedule_enabled(
    pool: &PgPool,
    id: &Uuid,
    enabled: bool,
) -> Result<Option<ReportSchedule>, sqlx::Error> {
    sqlx::query_as::<_, ReportSchedule>(
        "UPDATE report_schedules SET enabled = $2 WHERE id = $1
         RETURNING id, name, prompt, interval_minutes, output_path, enabled, last_run_at,
                   next_run_at, last_status, last_output_path, created_at",
    )
    .bind(id)
    .bind(enabled)
    .fetch_optional(pool)
    .await
}

pub async fn delete_schedule(pool: &PgPool, id: &Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM report_schedules WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn run_schedule_now(
    pool: &PgPool,
    chat_service: &ChatService,
    action_service: &ActionService,
    schedule: &ReportSchedule,
) -> anyhow::Result<String> {
    let answer = chat_service
        .generate_report(&schedule.prompt, 5)
        .await?;
    let markdown = format!(
        "# {}\n\n_Generated {}_\n\n{}\n",
        schedule.name,
        Utc::now().format("%Y-%m-%d %H:%M UTC"),
        answer
    );
    let write_result = action_service
        .write_text_file(&schedule.output_path, &markdown)
        .await;
    let now = Utc::now();
    let next_run = now + chrono::Duration::minutes(schedule.interval_minutes as i64);
    match write_result {
        Ok(msg) => {
            sqlx::query(
                "UPDATE report_schedules
                 SET last_run_at = $2, next_run_at = $3, last_status = 'ok', last_output_path = $4
                 WHERE id = $1",
            )
            .bind(schedule.id)
            .bind(now)
            .bind(next_run)
            .bind(&schedule.output_path)
            .execute(pool)
            .await?;
            info!(schedule = %schedule.name, output = %schedule.output_path, "Scheduled report generated");
            Ok(msg)
        }
        Err(e) => {
            sqlx::query(
                "UPDATE report_schedules
                 SET last_run_at = $2, next_run_at = $3, last_status = $4
                 WHERE id = $1",
            )
            .bind(schedule.id)
            .bind(now)
            .bind(next_run)
            .bind(format!("error: {}", e))
            .execute(pool)
            .await?;
            Err(e)
        }
    }
}

/// Background loop that checks for due scheduled reports every 30 seconds.
///
/// Each run rebuilds its workspace action service from the *active* watched
/// folder and auto-confirms (backups are still recorded for undo) so scheduled
/// output follows workspace switches without blocking on CLI prompts.
pub async fn run_scheduler_loop(
    pool: PgPool,
    chat_service: ChatService,
    runtime_state: RuntimeState,
    document_service: DocumentService,
    backup_max_operations: usize,
    shell_timeout: Duration,
) {
    let mut ticker = tokio::time::interval(Duration::from_secs(30));
    loop {
        ticker.tick().await;
        let due = match sqlx::query_as::<_, ReportSchedule>(
            "SELECT id, name, prompt, interval_minutes, output_path, enabled, last_run_at,
                    next_run_at, last_status, last_output_path, created_at
             FROM report_schedules
             WHERE enabled = TRUE AND next_run_at <= NOW()
             ORDER BY next_run_at ASC LIMIT 5",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                warn!(error = %e, "Failed to poll scheduled reports");
                continue;
            }
        };
        for schedule in due {
            let watched_folder = runtime_state.settings.read().await.watched_folder.clone();
            let guard = match WorkspaceGuard::new(&watched_folder) {
                Ok(g) => Arc::new(g),
                Err(e) => {
                    warn!(error = %e, "Scheduled report skipped: invalid workspace");
                    continue;
                }
            };
            let backups = match BackupManager::new(&guard, backup_max_operations) {
                Ok(b) => Arc::new(b),
                Err(e) => {
                    warn!(error = %e, "Scheduled report skipped: backup init failed");
                    continue;
                }
            };
            let actions = ActionService::new(
                guard,
                backups,
                Arc::new(AutoConfirmationHandler),
                document_service.clone(),
                shell_timeout,
            )
            .with_session_id("scheduler");
            if let Err(e) =
                run_schedule_now(&pool, &chat_service, &actions, &schedule).await
            {
                warn!(schedule = %schedule.name, error = %e, "Scheduled report failed");
            }
        }
    }
}
