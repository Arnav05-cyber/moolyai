use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, oneshot, watch, Mutex};
use uuid::Uuid;

use crate::actions::confirm::{ActionPlan, BoxFuture, ConfirmationHandler};

use super::dto::{
    ChatJobEventDto, ChatJobEventEnvelope, ChatJobResponseDto, ChatResponseDto, PendingApprovalDto,
};

const JOB_EVENT_CAPACITY: usize = 1024;

struct JobInner {
    status: &'static str,
    pending_approval: Option<PendingApprovalDto>,
    response: Option<ChatResponseDto>,
    error: Option<String>,
    partial_answer: String,
    seq: u64,
    events: broadcast::Sender<ChatJobEventEnvelope>,
    cancel: watch::Sender<bool>,
    cancel_requested: bool,
}

impl JobInner {
    fn emit(&mut self, event: ChatJobEventDto) {
        self.seq += 1;
        let _ = self.events.send(ChatJobEventEnvelope { seq: self.seq, event });
    }

    fn snapshot(&self) -> JobSnapshot {
        JobSnapshot {
            seq: self.seq,
            status: self.status,
            pending_approval: self.pending_approval.clone(),
            partial_answer: self.partial_answer.clone(),
            response: self.response.clone(),
            error: self.error.clone(),
        }
    }
}

/// Point-in-time state of a chat job, captured under the same lock that
/// subscribes to its live event feed so no event is missed or duplicated.
#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub seq: u64,
    pub status: &'static str,
    pub pending_approval: Option<PendingApprovalDto>,
    pub partial_answer: String,
    pub response: Option<ChatResponseDto>,
    pub error: Option<String>,
}

impl JobSnapshot {
    pub fn into_envelope(self) -> ChatJobEventEnvelope {
        ChatJobEventEnvelope {
            seq: self.seq,
            event: ChatJobEventDto::Snapshot {
                status: self.status,
                pending_approval: self.pending_approval,
                partial_answer: self.partial_answer,
                response: self.response,
                error: self.error,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Requested,
    AlreadyRequested,
    AlreadyCancelled,
    Finished,
    NotFound,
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
        let (events, _) = broadcast::channel(JOB_EVENT_CAPACITY);
        let (cancel, _) = watch::channel(false);
        jobs.insert(
            id.clone(),
            JobInner {
                status: "running",
                pending_approval: None,
                response: None,
                error: None,
                partial_answer: String::new(),
                seq: 0,
                events,
                cancel,
                cancel_requested: false,
            },
        );
        id
    }

    pub async fn cancel_receiver(&self, job_id: &str) -> Option<watch::Receiver<bool>> {
        self.jobs
            .lock()
            .await
            .get(job_id)
            .map(|job| job.cancel.subscribe())
    }

    pub async fn subscribe(
        &self,
        job_id: &str,
    ) -> Option<(broadcast::Receiver<ChatJobEventEnvelope>, JobSnapshot)> {
        let jobs = self.jobs.lock().await;
        let job = jobs.get(job_id)?;
        let receiver = job.events.subscribe();
        Some((receiver, job.snapshot()))
    }

    pub async fn snapshot(&self, job_id: &str) -> Option<JobSnapshot> {
        self.jobs
            .lock()
            .await
            .get(job_id)
            .map(JobInner::snapshot)
    }

    pub async fn push_delta(&self, job_id: &str, text: String) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            if !job.cancel_requested && matches!(job.status, "running" | "awaiting_approval") {
                job.partial_answer.push_str(&text);
                job.emit(ChatJobEventDto::Delta { text });
            }
        }
    }

    pub async fn reset_partial(&self, job_id: &str) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            if !job.cancel_requested && matches!(job.status, "running" | "awaiting_approval") {
                job.partial_answer.clear();
                job.emit(ChatJobEventDto::Reset);
            }
        }
    }

    /// Show a pending approval and emit it, unless cancellation already won the race.
    /// Returns `false` when the approval was not shown and the caller should clean it up.
    pub async fn set_awaiting_approval(
        &self,
        job_id: &str,
        approval: PendingApprovalDto,
    ) -> bool {
        let mut jobs = self.jobs.lock().await;
        let Some(job) = jobs.get_mut(job_id) else {
            return false;
        };
        if job.cancel_requested || job.status != "running" {
            return false;
        }
        job.status = "awaiting_approval";
        job.pending_approval = Some(approval.clone());
        job.emit(ChatJobEventDto::Approval {
            pending_approval: approval,
        });
        true
    }

    pub async fn set_running(&self, job_id: &str) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            if job.cancel_requested || job.status != "awaiting_approval" {
                return;
            }
            job.status = "running";
            job.pending_approval = None;
            job.emit(ChatJobEventDto::Running);
        }
    }

    /// Mark a completed answer as done, unless cancellation was requested while
    /// the final turn was finishing; in that case cancellation wins.
    pub async fn finish_done(&self, job_id: &str, response: ChatResponseDto) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            if job.cancel_requested {
                job.status = "cancelled";
                job.pending_approval = None;
                job.response = None;
                job.error = None;
                let partial_answer = job.partial_answer.clone();
                job.emit(ChatJobEventDto::Cancelled { partial_answer });
            } else {
                job.status = "done";
                job.pending_approval = None;
                job.response = Some(response.clone());
                job.emit(ChatJobEventDto::Done { response });
            }
        }
    }

    pub async fn set_error(&self, job_id: &str, error: String) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "error";
            job.pending_approval = None;
            job.error = Some(error.clone());
            job.emit(ChatJobEventDto::Error { error });
        }
    }

    pub async fn set_cancelled(&self, job_id: &str) {
        let mut jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = "cancelled";
            job.pending_approval = None;
            job.response = None;
            job.error = None;
            let partial_answer = job.partial_answer.clone();
            job.emit(ChatJobEventDto::Cancelled { partial_answer });
        }
    }

    pub async fn cancel_job(&self, job_id: &str) -> CancelOutcome {
        let (outcome, approval_id) = {
            let mut jobs = self.jobs.lock().await;
            let Some(job) = jobs.get_mut(job_id) else {
                return CancelOutcome::NotFound;
            };
            match job.status {
                "running" | "awaiting_approval" if job.cancel_requested => {
                    (CancelOutcome::AlreadyRequested, None)
                }
                "running" | "awaiting_approval" => {
                    job.cancel_requested = true;
                    let _ = job.cancel.send(true);
                    let approval_id = job.pending_approval.take().map(|a| a.id);
                    (CancelOutcome::Requested, approval_id)
                }
                "cancelled" => (CancelOutcome::AlreadyCancelled, None),
                _ => (CancelOutcome::Finished, None),
            }
        };
        if let Some(approval_id) = approval_id {
            self.approvals.lock().await.remove(&approval_id);
        }
        outcome
    }

    pub async fn get_job(&self, job_id: &str) -> Option<ChatJobResponseDto> {
        let jobs = self.jobs.lock().await;
        jobs.get(job_id).map(|j| ChatJobResponseDto {
            job_id: job_id.to_string(),
            status: j.status,
            pending_approval: j.pending_approval.clone(),
            response: j.response.clone(),
            error: j.error.clone(),
            partial_answer: if j.partial_answer.is_empty() {
                None
            } else {
                Some(j.partial_answer.clone())
            },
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

/// Bridges the Rig tool confirmation gate to the Folio desktop UI via SSE + POST approval.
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

            let shown = self
                .store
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
            if !shown {
                // Cancellation won before the approval could be surfaced.
                self.store.remove_approval(&approval_id).await;
                return false;
            }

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_response(answer: &str) -> ChatResponseDto {
        ChatResponseDto {
            answer: answer.to_string(),
            used_rag: false,
            effective_query: None,
            model: "test-model".to_string(),
            sources: Vec::new(),
            touched_paths: Vec::new(),
            input_tokens: 4,
            output_tokens: 2,
            cached: false,
            budget_warning: None,
        }
    }

    fn sample_approval() -> PendingApprovalDto {
        PendingApprovalDto {
            id: "approval-1".to_string(),
            tool: "edit_pdf".to_string(),
            summary: "Edit PDF".to_string(),
            targets: vec!["notes.pdf".to_string()],
            preview: "".to_string(),
            is_destructive: false,
        }
    }

    #[tokio::test]
    async fn job_events_stream_in_order_and_snapshot_has_final_state() {
        let store = JobStore::new();
        let job_id = store.create_job().await;
        let (mut rx, snapshot) = store.subscribe(&job_id).await.expect("subscribed");
        assert_eq!(snapshot.status, "running");
        assert_eq!(snapshot.seq, 0);

        store.push_delta(&job_id, "Hel".to_string()).await;
        store.push_delta(&job_id, "lo".to_string()).await;
        store
            .finish_done(&job_id, sample_response("Hello"))
            .await;

        let first = rx.recv().await.expect("delta 1");
        assert_eq!(first.seq, 1);
        assert!(matches!(
            first.event,
            ChatJobEventDto::Delta { ref text } if text == "Hel"
        ));
        let second = rx.recv().await.expect("delta 2");
        assert_eq!(second.seq, 2);
        assert!(matches!(
            second.event,
            ChatJobEventDto::Delta { ref text } if text == "lo"
        ));
        let third = rx.recv().await.expect("done");
        assert_eq!(third.seq, 3);
        assert!(matches!(
            third.event,
            ChatJobEventDto::Done { ref response } if response.answer == "Hello"
        ));

        let later = store.subscribe(&job_id).await.expect("late subscriber");
        assert_eq!(later.1.seq, 3);
        assert_eq!(later.1.status, "done");
        assert_eq!(later.1.partial_answer, "Hello");
        assert_eq!(
            later
                .1
                .response
                .as_ref()
                .map(|r| r.answer.as_str()),
            Some("Hello")
        );
        let envelope = later.1.into_envelope();
        let json = serde_json::to_value(&envelope).expect("json");
        assert_eq!(json["seq"], 3);
        assert_eq!(json["type"], "snapshot");
        assert_eq!(json["status"], "done");
        assert_eq!(json["partial_answer"], "Hello");
        assert_eq!(json["response"]["answer"], "Hello");
    }

    #[tokio::test]
    async fn cancel_job_signals_task_and_emits_cancelled_event() {
        let store = JobStore::new();
        let job_id = store.create_job().await;
        let mut cancel_rx = store.cancel_receiver(&job_id).await.expect("receiver");
        let (mut events, _) = store.subscribe(&job_id).await.expect("events");
        store.push_delta(&job_id, "partial".to_string()).await;

        assert_eq!(store.cancel_job(&job_id).await, CancelOutcome::Requested);
        // Repeated cancel calls while the task is still winding down are idempotent.
        assert_eq!(
            store.cancel_job(&job_id).await,
            CancelOutcome::AlreadyRequested
        );
        assert!(*cancel_rx.borrow());
        cancel_rx.changed().await.expect("cancel signal");

        // The task observes cancel and marks the job cancelled; partial text stays available.
        store.push_delta(&job_id, " ignored after cancel request".to_string()).await;
        store.set_cancelled(&job_id).await;

        let first = events.recv().await.expect("delta");
        assert_eq!(first.seq, 1);
        let second = events.recv().await.expect("cancelled");
        assert_eq!(second.seq, 2);
        assert!(matches!(
            second.event,
            ChatJobEventDto::Cancelled { ref partial_answer } if partial_answer == "partial"
        ));
        let job = store.get_job(&job_id).await.expect("job");
        assert_eq!(job.status, "cancelled");
        assert_eq!(job.partial_answer.as_deref(), Some("partial"));
        assert!(job.response.is_none());
        assert_eq!(store.cancel_job(&job_id).await, CancelOutcome::AlreadyCancelled);
    }

    #[tokio::test]
    async fn cancel_job_handles_finished_unknown_and_pending_approval() {
        let store = JobStore::new();
        assert_eq!(store.cancel_job("missing").await, CancelOutcome::NotFound);

        let done_id = store.create_job().await;
        store.finish_done(&done_id, sample_response("done")).await;
        assert_eq!(store.cancel_job(&done_id).await, CancelOutcome::Finished);

        let waiting_id = store.create_job().await;
        let (mut rx, _) = store.subscribe(&waiting_id).await.expect("subscribed");
        assert!(
            store
                .set_awaiting_approval(&waiting_id, sample_approval())
                .await
        );
        let approval_event = rx.recv().await.expect("approval event");
        assert!(matches!(
            approval_event.event,
            ChatJobEventDto::Approval { .. }
        ));
        let (tx, _approval_rx) = oneshot::channel();
        store.register_approval("approval-1".to_string(), tx).await;
        assert_eq!(
            store.cancel_job(&waiting_id).await,
            CancelOutcome::Requested
        );
        // Cancellation unregisters the pending approval so late decisions fail cleanly.
        assert!(!store.resolve_approval("approval-1", true).await);
        let snapshot = store.snapshot(&waiting_id).await.expect("snapshot");
        assert!(snapshot.pending_approval.is_none());
        let job = store.get_job(&waiting_id).await.expect("job");
        assert_eq!(job.status, "awaiting_approval");
    }

    #[tokio::test]
    async fn cancellation_wins_over_late_approval_and_late_completion() {
        let store = JobStore::new();

        // Cancellation before an approval can be surfaced suppresses the approval event.
        let late_approval_id = store.create_job().await;
        let (mut approval_events, _) = store.subscribe(&late_approval_id).await.expect("events");
        assert_eq!(
            store.cancel_job(&late_approval_id).await,
            CancelOutcome::Requested
        );
        assert!(
            !store
                .set_awaiting_approval(&late_approval_id, sample_approval())
                .await
        );
        store.set_running(&late_approval_id).await;
        assert!(approval_events.try_recv().is_err());

        // Cancellation requested as the answer completes emits Cancelled, not Done.
        let late_done_id = store.create_job().await;
        let (mut done_events, _) = store.subscribe(&late_done_id).await.expect("events");
        store.push_delta(&late_done_id, "partial".to_string()).await;
        assert_eq!(
            store.cancel_job(&late_done_id).await,
            CancelOutcome::Requested
        );
        store
            .finish_done(&late_done_id, sample_response("late answer"))
            .await;
        let delta = done_events.recv().await.expect("delta");
        assert!(matches!(delta.event, ChatJobEventDto::Delta { .. }));
        let terminal = done_events.recv().await.expect("cancelled");
        assert!(matches!(
            terminal.event,
            ChatJobEventDto::Cancelled { ref partial_answer } if partial_answer == "partial"
        ));
        let job = store.get_job(&late_done_id).await.expect("job");
        assert_eq!(job.status, "cancelled");
        assert!(job.response.is_none());
    }

    #[test]
    fn job_event_envelopes_serialize_flat_type_fields() {
        let envelope = ChatJobEventEnvelope {
            seq: 7,
            event: ChatJobEventDto::Delta {
                text: "token".to_string(),
            },
        };
        assert_eq!(
            serde_json::to_value(&envelope).expect("json"),
            json!({"seq": 7, "type": "delta", "text": "token"})
        );
        let done = ChatJobEventEnvelope {
            seq: 8,
            event: ChatJobEventDto::Done {
                response: sample_response("ok"),
            },
        };
        let json = serde_json::to_value(&done).expect("json");
        assert_eq!(json["seq"], 8);
        assert_eq!(json["type"], "done");
        assert_eq!(json["response"]["answer"], "ok");
    }
}
