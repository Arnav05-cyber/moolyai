
use std::path::Path;
use std::time::Duration;

use notify_debouncer_full::{
    new_debouncer,
    notify::{
        Event, EventKind, RecursiveMode,
        event::{ModifyKind, RenameMode},
    },
    DebounceEventResult,
};

use sqlx::PgPool;
use tokio::sync::mpsc;

use crate::pdf::{is_pdf_path, normalize_path, Embedder};
use crate::services::document_service;

pub fn start_watcher(
    directory: &str,
    pool: PgPool,
    embedding_model: Embedder,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {

    let (tx, mut rx) =
        mpsc::unbounded_channel::<DebounceEventResult>();

    // Wait for one second of inactivity before delivering events.
    let mut debouncer = new_debouncer(
        Duration::from_secs(1),
        None,
        tx,
    )?;

    debouncer.watch(
        Path::new(directory),
        RecursiveMode::NonRecursive,
    )?;

    tokio::spawn(async move {
        // Keep the debouncer alive for the lifetime of this task.
        let _debouncer = debouncer;

        while let Some(result) = rx.recv().await {

            let events = match result {
                Ok(events) => events,
                Err(errors) => {
                    for error in errors {
                        eprintln!("[Watcher error: {}]", error);
                    }
                    continue;
                }
            };

            for debounced_event in events {
                let event = debounced_event.event;

                match event.kind {

                    // New or modified PDF
                    EventKind::Create(_)
                    | EventKind::Modify(ModifyKind::Data(_))
                    | EventKind::Modify(ModifyKind::Any)
                    | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {

                        for path in event.paths {
                            handle_pdf_change(
                                &path,
                                &pool,
                                &embedding_model,
                            ).await;
                        }
                    }

                    // Deleted PDF or renamed-away PDF
                    EventKind::Remove(_)
                    | EventKind::Modify(
                        ModifyKind::Name(RenameMode::From)
                    ) => {

                        for path in event.paths {
                            handle_pdf_removal(&path, &pool).await;
                        }
                    }

                    // A rename event containing both old and new paths
                    EventKind::Modify(
                        ModifyKind::Name(RenameMode::Both)
                    ) => {

                        if event.paths.len() >= 2 {
                            let old_path = &event.paths[0];
                            let new_path = &event.paths[1];

                            handle_pdf_removal(
                                old_path,
                                &pool,
                            ).await;

                            handle_pdf_change(
                                new_path,
                                &pool,
                                &embedding_model,
                            ).await;
                        }
                    }

                    _ => {}
                }
            }
        }
    });

    Ok(())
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

        let current_state = (
            metadata.len(),
            metadata.modified().ok(),
        );

        if previous_state == Some(current_state) {
            stable_samples += 1;

            // Three consecutive identical observations.
            if stable_samples >= 2 {
                return true;
            }
        } else {
            stable_samples = 0;
        }

        previous_state = Some(current_state);

        tokio::time::sleep(
            Duration::from_millis(500)
        ).await;
    }

    false
}


/// Handle a newly created or modified PDF.
async fn handle_pdf_change(
    path: &Path,
    pool: &PgPool,
    embedding_model: &Embedder,
) {

    if !is_pdf_path(path) {
        return;
    }

    if !wait_until_file_is_stable(path).await {
        eprintln!(
            "[PDF not ready or unavailable: {:?}]",
            path
        );
        return;
    }

    match document_service::ingest_pdf(
        pool,
        path,
        embedding_model,
    ).await {

        Ok(()) => {
            println!(
                "[Processed PDF: {:?}]",
                path
            );
        }

        Err(e) => {
            eprintln!(
                "[Failed to process PDF {:?}: {}]",
                path, e
            );
        }
    }
}


/// Remove a deleted or renamed PDF from the database.
async fn handle_pdf_removal(
    path: &Path,
    pool: &PgPool,
) {

    if !is_pdf_path(path) {
        return;
    }

    let normalized_path = normalize_path(path)
        .to_string_lossy()
        .into_owned();

    match document_service::delete_document_by_path(
        pool,
        &normalized_path,
    ).await {

        Ok(()) => {
            println!(
                "[Removed PDF from database: {:?}]",
                path
            );
        }

        Err(e) => {
            eprintln!(
                "[Failed to remove PDF {:?}: {}]",
                path, e
            );
        }
    }
}
