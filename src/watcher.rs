use std::path::Path;
use std::time::Duration;

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use sqlx::PgPool;
use tokio::sync::mpsc;

use crate::pdf::{is_pdf_path, normalize_path, Embedder};
use crate::services::document_service;

pub fn start_watcher(
    directory: &str,
    pool: PgPool,
    embedding_model: Embedder,
) -> notify::Result<()> {

    let (tx, mut rx) = mpsc::unbounded_channel::<notify::Result<Event>>();

    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })?;

    watcher.watch(Path::new(directory), RecursiveMode::NonRecursive)?;

    tokio::spawn(async move {
        let _watcher = watcher;

        while let Some(res) = rx.recv().await {
            let Ok(event) = res else {
                eprintln!("Error in watching");
                continue;
            };

            match event.kind {
                // New PDF or modified PDF
                EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Data(_))
                | EventKind::Modify(ModifyKind::Any)
                | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                    for path in event.paths {
                        if !is_pdf_path(&path) {
                            continue;
                        }

                        // Give the filesystem time to finish writing the file
                        tokio::time::sleep(Duration::from_millis(500)).await;

                        if !path.is_file() {
                            continue;
                        }

                        match document_service::ingest_pdf(
                            &pool,
                            &path,
                            &embedding_model,
                        )
                        .await
                        {
                            Ok(()) => {
                                println!("[Indexed/Updated PDF: {:?}]", path);
                            }
                            Err(e) => {
                                eprintln!(
                                    "[Failed to index {:?}: {}]",
                                    path, e
                                );
                            }
                        }
                    }
                }

                // Deleted PDF or renamed-away PDF
                EventKind::Remove(_)
                | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    for path in event.paths {
                        if !is_pdf_path(&path) {
                            continue;
                        }

                        let normalized_path = path
                            .to_string_lossy()
                            .replace('\\', "/")
                            .to_lowercase();

                        match document_service::delete_document_by_path(
                            &pool,
                            &normalized_path,
                        )
                        .await
                        {
                            Ok(()) => {
                                println!("[Removed PDF from database: {:?}]", path);
                            }
                            Err(e) => {
                                eprintln!(
                                    "[Failed to remove {:?}: {}]",
                                    path, e
                                );
                            }
                        }
                    }
                }

                _ => {}
            }
        }
    });

    Ok(())
}
