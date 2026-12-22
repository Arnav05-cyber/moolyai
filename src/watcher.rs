use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use notify_debouncer_full::{
    new_debouncer,
    notify::{
        event::{ModifyKind, RemoveKind, RenameMode},
        EventKind, RecursiveMode,
    },
    DebounceEventResult,
};
use tokio::sync::{mpsc, Semaphore};
use tracing::{debug, error, info, warn};

use crate::extractors::SupportedFormat;
use crate::services::document_service::{DocumentService, IngestOutcome};

/// Maximum number of debounced filesystem jobs processed concurrently.
const WATCHER_MAX_CONCURRENT_JOBS: usize = 4;
/// Files within a newly discovered/renamed directory processed concurrently.
const DIRECTORY_INGEST_CONCURRENCY: usize = 4;

/// Handle keeping a filesystem watcher alive. Dropping it stops the background task cleanly.
pub struct WatcherHandle {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Spawn a bounded background job so slow extraction/embedding never blocks the
/// watcher's debounced event loop.
fn spawn_watcher_job<F>(semaphore: Arc<Semaphore>, job: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let Ok(_permit) = semaphore.acquire_owned().await else {
            return;
        };
        job.await;
    });
}

pub fn start_watcher(
    directory: &Path,
    document_service: DocumentService,
    auto_index_enabled: Arc<AtomicBool>,
) -> Result<WatcherHandle, Box<dyn std::error::Error + Send + Sync>> {
    let (tx, mut rx) = mpsc::unbounded_channel::<DebounceEventResult>();

    // Wait for one second of inactivity before delivering events.
    let mut debouncer = new_debouncer(Duration::from_secs(1), None, tx)?;

    debouncer.watch(directory, RecursiveMode::Recursive)?;

    let task = tokio::spawn(async move {
        // Keep the debouncer alive for the lifetime of this task.
        let _debouncer = debouncer;
        let job_semaphore = Arc::new(Semaphore::new(WATCHER_MAX_CONCURRENT_JOBS));

        while let Some(result) = rx.recv().await {
            let events = match result {
                Ok(events) => events,
                Err(errors) => {
                    for err in errors {
                        error!(error = %err, "Filesystem watcher error");
                    }
                    continue;
                }
            };

            for debounced_event in events {
                let event = debounced_event.event;

                match event.kind {
                    // New or modified file/folder — respect opt-in auto_index flag!
                    EventKind::Create(_)
                    | EventKind::Modify(ModifyKind::Data(_))
                    | EventKind::Modify(ModifyKind::Any)
                    | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                        if !auto_index_enabled.load(Ordering::Acquire) {
                            continue;
                        }
                        for path in event.paths {
                            let service = document_service.clone();
                            if path.is_dir() {
                                spawn_watcher_job(job_semaphore.clone(), async move {
                                    ingest_directory_tree(&path, &service).await;
                                });
                            } else {
                                spawn_watcher_job(job_semaphore.clone(), async move {
                                    handle_document_change(&path, &service).await;
                                });
                            }
                        }
                    }

                    // Deleted or renamed-away file or folder
                    EventKind::Remove(remove_kind) => {
                        let is_folder = matches!(remove_kind, RemoveKind::Folder);
                        for path in event.paths {
                            let service = document_service.clone();
                            spawn_watcher_job(job_semaphore.clone(), async move {
                                if is_folder {
                                    handle_folder_removal(&path, &service).await;
                                } else {
                                    handle_path_removal(&path, &service).await;
                                }
                            });
                        }
                    }

                    EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                        for path in event.paths {
                            let service = document_service.clone();
                            spawn_watcher_job(job_semaphore.clone(), async move {
                                handle_path_removal(&path, &service).await;
                            });
                        }
                    }

                    // Atomic save or rename containing both old and new paths
                    // (e.g. notes.tmp -> notes.docx, or renaming a subfolder).
                    // Kept in one sequential job so move detection can reuse embeddings.
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                        if event.paths.len() >= 2 {
                            let old_path = event.paths[0].clone();
                            let new_path = event.paths[1].clone();
                            let service = document_service.clone();
                            let auto_index = auto_index_enabled.load(Ordering::Acquire);

                            spawn_watcher_job(job_semaphore.clone(), async move {
                                if auto_index {
                                    if new_path.is_dir() {
                                        ingest_directory_tree(&new_path, &service).await;
                                        handle_folder_removal(&old_path, &service).await;
                                    } else {
                                        if SupportedFormat::is_supported_path(&new_path) {
                                            handle_document_change(&new_path, &service).await;
                                        }
                                        handle_path_removal(&old_path, &service).await;
                                    }
                                } else {
                                    handle_path_removal(&old_path, &service).await;
                                }
                            });
                        }
                    }

                    _ => {}
                }
            }
        }
    });

    Ok(WatcherHandle { task })
}

/// Recursively ingest supported files inside a newly added/renamed directory.
/// Files are processed with bounded concurrency so large folders finish quickly.
async fn ingest_directory_tree(dir: &Path, document_service: &DocumentService) {
    let files = collect_supported_files(dir).await;
    futures_util::stream::iter(files)
        .for_each_concurrent(DIRECTORY_INGEST_CONCURRENCY, |path| {
            let service = document_service.clone();
            async move {
                handle_document_change(&path, &service).await;
            }
        })
        .await;
}

async fn collect_supported_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];

    while let Some(current) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&current).await {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if SupportedFormat::is_supported_path(&path) {
                files.push(path);
            }
        }
    }

    files
}

/// Wait until the file's size and modification time stop changing.
async fn wait_until_file_is_stable(path: &Path) -> bool {
    let mut previous_state = None;
    let mut stable_samples = 0;

    for _ in 0..8 {
        let metadata = match tokio::fs::metadata(path).await {
            Ok(metadata) => metadata,
            Err(_) => return false,
        };

        if !metadata.is_file() || metadata.len() == 0 {
            return false;
        }

        let current_state = (metadata.len(), metadata.modified().ok());

        if previous_state == Some(current_state) {
            stable_samples += 1;
            if stable_samples >= 2 {
                return true;
            }
        } else {
            stable_samples = 0;
        }

        previous_state = Some(current_state);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    false
}

async fn handle_document_change(path: &Path, document_service: &DocumentService) {
    if !SupportedFormat::is_supported_path(path) {
        return;
    }

    if !wait_until_file_is_stable(path).await {
        debug!(path = ?path, "File not ready or empty; skipping watcher event");
        return;
    }

    match document_service.ingest_document(path).await {
        Ok(IngestOutcome::Ingested) => info!(path = ?path, "Watcher ingested new document"),
        Ok(IngestOutcome::Updated) => info!(path = ?path, "Watcher updated modified document"),
        Ok(IngestOutcome::Moved) => info!(path = ?path, "Watcher updated moved document location"),
        Ok(IngestOutcome::Skipped) => {}
        Err(e) => warn!(path = ?path, error = %e, "Watcher failed to process document"),
    }
}

async fn handle_path_removal(path: &Path, document_service: &DocumentService) {
    if SupportedFormat::is_supported_path(path) {
        if let Err(e) = document_service.delete_document_by_path(path).await {
            warn!(path = ?path, error = %e, "Watcher failed to remove document");
        }
    } else if path.extension().is_none() || !path.exists() {
        // Handle deleted/renamed folders whose events lack a file extension.
        handle_folder_removal(path, document_service).await;
    }
}

async fn handle_folder_removal(dir_path: &Path, document_service: &DocumentService) {
    if let Err(e) = document_service.delete_documents_under_dir(dir_path).await {
        warn!(dir = ?dir_path, error = %e, "Watcher failed to remove documents under folder");
    }
}
