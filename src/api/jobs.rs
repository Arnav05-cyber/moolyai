use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

use crate::actions::confirm::{ActionPlan, BoxFuture, ConfirmationHandler};

use super::dto::{ChatJobResponseDto, ChatResponseDto, PendingApprovalDto};

struct JobInner {
    status: &'static str,
    pending_approval: Option<PendingApprovalDto>,
    response: Option<ChatResponseDto>,
    error: Option<String>,
}

#[derive(Clone, Default)]
pub struct JobStore {
    jobs: Arc<Mutex<HashMap<String, JobInner>>>,
    approvals: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

impl JobStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn create_job(&self) -> String {
        let id = Uuid::new_v4().to_string();
        let mut jobs = self.jobs.lock().await;
        // Keep memory bounded by pruning completed old entries when oversized.
        if jobs.len() > 100 {
            jobs.retain(|_, v| matches!(v.status, "running" | "awaiting_approval"));
        }
        jobs.insert(
            id.clone(),
            JobInner {
                status: "running",
                pending_approval: None,
                response: None,
                error: None,
            },
        );
        id
    }

    pub async fn set_awaiting_approval(&self, job_id: &str, approval: PendingApprovalDto) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "awaiting_approval";
            job.pending_approval = Some(approval);
        }
    }

    pub async fn set_running(&self, job_id: &str) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "running";
            job.pending_approval = None;
        }
    }

    pub async fn set_done(&self, job_id: &str, response: ChatResponseDto) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "done";
            job.pending_approval = None;
            job.response = Some(response);
        }
    }

    pub async fn set_error(&self, job_id: &str, error: String) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "error";
            job.pending_approval = None;
            job.error = Some(error);
        }
    }

    pub async fn get_job(&self, job_id: &str) -> Option<ChatJobResponseDto> {
        let jobs = self.jobs.lock().await;
        jobs.get(job_id).map(|j| ChatJobResponseDto {
            job_id: job_id.to_string(),
            status: j.status,
            pending_approval: j.pending_approval.clone(),
            response: j.response.clone(),
            error: j.error.clone(),
        })
    }

    pub async fn register_approval(&self, approval_id: String, tx: oneshot::Sender<bool>) {
        self.approvals.lock().await.insert(approval_id, tx);
    }

    pub async fn resolve_approval(&self, approval_id: &str, approve: bool) -> bool {
        let sender = self.approvals.lock().await.remove(approval_id);
        if let Some(tx) = sender {
            tx.send(approve).is_ok()
        } else {
            false
        }
    }

    pub async fn remove_approval(&self, approval_id: &str) {
        self.approvals.lock().await.remove(approval_id);
    }
}

/// Bridges the Rig tool confirmation gate to the Folio desktop UI via polling + POST approval.
pub struct ApiConfirmationHandler {
    job_id: String,
    store: JobStore,
}

impl ApiConfirmationHandler {
    pub fn new(job_id: String, store: JobStore) -> Self {
        Self { job_id, store }
    }
}

impl ConfirmationHandler for ApiConfirmationHandler {
    fn confirm<'a>(&'a self, plan: &'a ActionPlan) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let approval_id = Uuid::new_v4().to_string();
            let (tx, rx) = oneshot::channel::<bool>();

            self.store
                .register_approval(approval_id.clone(), tx)
                .await;

            self.store
                .set_awaiting_approval(
                    &self.job_id,
                    PendingApprovalDto {
                        id: approval_id.clone(),
                        tool: plan.tool.clone(),
                        summary: plan.summary.clone(),
                        targets: plan.targets.clone(),
                        preview: plan.preview.clone(),
                        is_destructive: plan.is_destructive,
                    },
                )
                .await;

            // Wait up to 5 minutes for user approval; reject automatically on timeout.
            let approved = tokio::time::timeout(Duration::from_secs(300), rx)
                .await
                .ok()
                .and_then(|res| res.ok())
                .unwrap_or(false);

            self.store.remove_approval(&approval_id).await;
            self.store.set_running(&self.job_id).await;

            approved
        })
    }
}
