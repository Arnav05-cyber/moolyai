use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::{mpsc, RwLock};

use crate::pdf::{is_pdf_path, normalize_path, process_pdf, Embedder};
use crate::store::KnowledgeBase;

pub fn start_watcher(
    directory: &str,
    knowledge_base: Arc<RwLock<KnowledgeBase>>,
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
                EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Data(_))
                | EventKind::Modify(ModifyKind::Any)
                | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                    for path in event.paths {
                        if !is_pdf_path(&path) {
                            continue;
                        }

                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if !path.is_file() {
                            continue;
                        }

                        match process_pdf(&path, &embedding_model).await {
                            Ok(new_embeddings) => {
                                let key = normalize_path(&path);
                                let mut kb = knowledge_base.write().await;
                                kb.upsert(key, new_embeddings);
                                println!("[Indexed/Updated PDF: {:?}]", path);
                            }
                            Err(e) => {
                                eprintln!("[Failed to index {:?}: {}]", path, e);
                            }
                        }
                    }
                }
                EventKind::Remove(_)
                | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    for path in event.paths {
                        if !is_pdf_path(&path) {
                            continue;
                        }

                        let key = normalize_path(&path);
                        let mut kb = knowledge_base.write().await;
                        if kb.remove(&key) {
                            println!("[Removed PDF from store: {:?}]", path);
                        }
                    }
                }
                _ => {}
            }
        }
    });

    Ok(())
}
