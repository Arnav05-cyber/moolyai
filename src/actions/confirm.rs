use std::future::Future;
use std::io::{self, Write};
use std::pin::Pin;

use tokio::io::{AsyncBufReadExt, BufReader};

/// Preview of a pending mutating action presented to the user before execution.
#[derive(Debug, Clone)]
pub struct ActionPlan {
    pub tool: String,
    pub summary: String,
    pub targets: Vec<String>,
    pub preview: String,
    pub is_destructive: bool,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction for confirming mutating actions.
///
/// Implemented by `CliConfirmationHandler` today; future Axum SSE / Tauri desktop
/// UIs can plug in an event-driven approval dialog with zero changes to action logic.
pub trait ConfirmationHandler: Send + Sync {
    fn confirm<'a>(&'a self, plan: &'a ActionPlan) -> BoxFuture<'a, bool>;
}

pub struct CliConfirmationHandler;

/// Confirms actions programmatically for explicit HTTP API calls and unattended
/// scheduled reports (which still create backups and record audit entries).
pub struct AutoConfirmationHandler;

impl ConfirmationHandler for AutoConfirmationHandler {
    fn confirm<'a>(&'a self, _plan: &'a ActionPlan) -> BoxFuture<'a, bool> {
        Box::pin(async move { true })
    }
}

impl ConfirmationHandler for CliConfirmationHandler {
    fn confirm<'a>(&'a self, plan: &'a ActionPlan) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            println!("\n==================== ACTION APPROVAL ====================");
            println!(
                "Tool:    {}{}",
                plan.tool,
                if plan.is_destructive { " [DESTRUCTIVE]" } else { "" }
            );
            println!("Summary: {}", plan.summary);
            if !plan.targets.is_empty() {
                println!("Targets: {}", plan.targets.join(", "));
            }
            if !plan.preview.is_empty() {
                println!("---------------------------------------------------------");
                println!("{}", plan.preview);
            }
            println!("=========================================================");
            print!("Approve this action? [y/N]: ");
            let _ = io::stdout().flush();

            let mut line = String::new();
            let mut reader = BufReader::new(tokio::io::stdin());
            match reader.read_line(&mut line).await {
                Ok(_) => matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
                Err(_) => false,
            }
        })
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub struct StaticConfirmationHandler {
    pub approve: bool,
}

#[cfg(test)]
impl ConfirmationHandler for StaticConfirmationHandler {
    fn confirm<'a>(&'a self, _plan: &'a ActionPlan) -> BoxFuture<'a, bool> {
        let approve = self.approve;
        Box::pin(async move { approve })
    }
}
