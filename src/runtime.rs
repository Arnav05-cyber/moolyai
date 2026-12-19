use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

use crate::extractors::SupportedFormat;
use crate::services::document_service::{DocumentService, IngestOutcome};
use crate::watcher::{self, WatcherHandle};

pub const SETTINGS_FILE_NAME: &str = "folio_settings.json";

/// Curated Gemini completion models available in Folio's Settings dropdown.
pub const AVAILABLE_MODELS: &[(&str, &str)] = &[
    ("gemini-3-flash-preview", "Gemini 3 Flash (Preview)"),
    ("gemini-3.1-flash-lite-preview", "Gemini 3.1 Flash Lite"),
    ("gemini-2.5-flash", "Gemini 2.5 Flash"),
    ("gemini-2.5-pro-preview-06-05", "Gemini 2.5 Pro"),
    ("gemini-2.0-flash", "Gemini 2.0 Flash"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSettings {
    pub watched_folder: PathBuf,
    pub completion_model: String,
    pub retrieval_top_k: i64,
}

impl RuntimeSettings {
    pub fn load_or_default(
        default_folder: PathBuf,
        default_model: String,
        default_top_k: i64,
    ) -> Self {
        let path = Path::new(SETTINGS_FILE_NAME);
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(mut parsed) = serde_json::from_str::<RuntimeSettings>(&raw) {
                parsed.retrieval_top_k = parsed.retrieval_top_k.clamp(1, 15);
                if parsed.completion_model.trim().is_empty() {
                    parsed.completion_model = default_model;
                }
                return parsed;
            }
        }

        Self {
            watched_folder: default_folder,
            completion_model: default_model,
            retrieval_top_k: default_top_k.clamp(1, 15),
        }
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        fs::write(SETTINGS_FILE_NAME, json)
            .with_context(|| format!("Failed to save {}", SETTINGS_FILE_NAME))?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct RuntimeState {
    pub settings: Arc<RwLock<RuntimeSettings>>,
    watcher: Arc<Mutex<Option<WatcherHandle>>>,
}

impl RuntimeState {
    pub fn new(initial_settings: RuntimeSettings) -> Self {
        Self {
            settings: Arc::new(RwLock::new(initial_settings)),
            watcher: Arc::new(Mutex::new(None)),
        }
    }

    /// Replace the active recursive filesystem watcher cleanly.
    pub async fn start_or_switch_watcher(
        &self,
        dir: &Path,
        document_service: DocumentService,
    ) -> Result<()> {
        if !dir.exists() {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create directory {:?}", dir))?;
        }
        if !dir.is_dir() {
            anyhow::bail!("Watched path is not a directory: {:?}", dir);
        }

        let handle = watcher::start_watcher(dir, document_service)
            .map_err(|e| anyhow::anyhow!("Failed to start watcher on {:?}: {}", dir, e))?;

        let mut guard = self.watcher.lock().await;
        // Dropping the previous WatcherHandle aborts the old task & releases the debouncer.
        *guard = Some(handle);
        info!(dir = ?dir, "Active filesystem watcher attached");
        Ok(())
    }
}

/// Recursively collect all supported non-hidden files under `dir`.
pub fn collect_supported_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

        if name.starts_with('.') {
            continue;
        }

        if path.is_dir() {
            collect_supported_files(&path, out)?;
        } else if path.is_file() && SupportedFormat::is_supported_path(&path) {
            out.push(path);
        }
    }
    Ok(())
}

/// Run a full recursive scan + reconciliation pass (used on startup and folder switch).
pub async fn scan_and_reconcile(
    dir: &Path,
    document_service: &DocumentService,
) -> (usize, usize, usize, usize, usize, usize) {
    let mut files = Vec::new();
    if let Err(e) = collect_supported_files(dir, &mut files) {
        warn!(dir = ?dir, error = %e, "Failed to scan directory");
        return (0, 0, 0, 0, 0, 1);
    }
    files.sort();

    let mut ingested = 0usize;
    let mut updated = 0usize;
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for path in &files {
        match document_service.ingest_document(path).await {
            Ok(IngestOutcome::Ingested) => ingested += 1,
            Ok(IngestOutcome::Updated) => updated += 1,
            Ok(IngestOutcome::Moved) => moved += 1,
            Ok(IngestOutcome::Skipped) => skipped += 1,
            Err(e) => {
                failed += 1;
                warn!(path = ?path, error = %e, "Failed to ingest document during scan");
            }
        }
    }

    let removed_stale = document_service
        .reconcile_missing_files(dir, &files)
        .await
        .unwrap_or(0);

    (ingested, updated, moved, skipped, removed_stale, failed)
}
