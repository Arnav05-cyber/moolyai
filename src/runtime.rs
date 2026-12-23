use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

use crate::extractors::SupportedFormat;
use crate::services::document_service::{DocumentService, IngestOutcome};
use crate::watcher::{self, WatcherHandle};

pub const SETTINGS_FILE_NAME: &str = "folio_settings.json";
const MAX_PREVIEW_FILES: usize = 5000;

/// Curated Gemini completion models available in Folio's Settings dropdown.
pub const AVAILABLE_MODELS: &[(&str, &str)] = &[
    ("gemini-3-flash-preview", "Gemini 3 Flash (Preview)"),
    ("gemini-3.1-flash-lite-preview", "Gemini 3.1 Flash Lite"),
    ("gemini-2.5-flash", "Gemini 2.5 Flash"),
    ("gemini-2.5-pro-preview-06-05", "Gemini 2.5 Pro"),
    ("gemini-2.0-flash", "Gemini 2.0 Flash"),
];

fn default_true() -> bool {
    true
}

fn default_rrf_k() -> f64 {
    60.0
}

fn default_max_chunks_per_doc() -> usize {
    2
}

fn default_budget_warn_ratio() -> f64 {
    0.8
}

fn default_budget_enforcement() -> String {
    "warn".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSettings {
    pub watched_folder: PathBuf,
    pub completion_model: String,
    pub retrieval_top_k: i64,
    /// When true, new/modified files in `watched_folder` are automatically indexed & embedded.
    /// When false (e.g., user chose "Browse & edit only" for Downloads), zero automatic embedding occurs.
    #[serde(default = "default_true")]
    pub auto_index: bool,
    /// Cache side-effect-free assistant responses in memory.
    #[serde(default = "default_true")]
    pub response_cache_enabled: bool,
    /// Expand queries with keyword variants and fuse results via RRF.
    #[serde(default = "default_true")]
    pub query_expansion_enabled: bool,
    /// Rerank RRF-fused candidates by cached query-to-chunk semantic similarity.
    #[serde(default = "default_true")]
    pub rerank_enabled: bool,
    #[serde(default = "default_rrf_k")]
    pub rrf_k: f64,
    #[serde(default = "default_max_chunks_per_doc")]
    pub max_chunks_per_doc: usize,
    /// Daily token budget (0 = unlimited). Prompt-call tokens count; cache hits do not.
    #[serde(default)]
    pub daily_token_budget: u64,
    /// Monthly estimated cost budget in USD (0 = unlimited).
    #[serde(default)]
    pub monthly_cost_budget_usd: f64,
    /// Fraction of a budget at which warnings start (0.1..=1.0).
    #[serde(default = "default_budget_warn_ratio")]
    pub budget_warn_ratio: f64,
    /// "warn" (allow over-budget calls with a warning) or "block" (reject calls).
    #[serde(default = "default_budget_enforcement")]
    pub budget_enforcement: String,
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
                parsed.rrf_k = if parsed.rrf_k.is_finite() { parsed.rrf_k.clamp(1.0, 1000.0) } else { 60.0 };
                parsed.max_chunks_per_doc = parsed.max_chunks_per_doc.clamp(1, 10);
                parsed.monthly_cost_budget_usd = if parsed.monthly_cost_budget_usd.is_finite() {
                    parsed.monthly_cost_budget_usd.max(0.0)
                } else {
                    0.0
                };
                parsed.budget_warn_ratio = if parsed.budget_warn_ratio.is_finite() {
                    parsed.budget_warn_ratio.clamp(0.1, 1.0)
                } else {
                    0.8
                };
                if !parsed.budget_enforcement.eq_ignore_ascii_case("block") {
                    parsed.budget_enforcement = "warn".to_string();
                } else {
                    parsed.budget_enforcement = "block".to_string();
                }
                return parsed;
            }
        }

        Self {
            watched_folder: default_folder,
            completion_model: default_model,
            retrieval_top_k: default_top_k.clamp(1, 15),
            auto_index: true,
            response_cache_enabled: true,
            query_expansion_enabled: true,
            rerank_enabled: true,
            rrf_k: 60.0,
            max_chunks_per_doc: 2,
            daily_token_budget: 0,
            monthly_cost_budget_usd: 0.0,
            budget_warn_ratio: 0.8,
            budget_enforcement: "warn".to_string(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        fs::write(SETTINGS_FILE_NAME, json)
            .with_context(|| format!("Failed to save {}", SETTINGS_FILE_NAME))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderPreview {
    pub folder: String,
    pub total_files: usize,
    pub total_bytes: u64,
    pub truncated: bool,
    pub counts_by_type: BTreeMap<String, usize>,
    pub sample_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredFile {
    pub relative_path: String,
    pub file_name: String,
    pub file_type: String,
    pub size_bytes: u64,
    pub full_path: String,
}

#[derive(Clone)]
pub struct RuntimeState {
    pub settings: Arc<RwLock<RuntimeSettings>>,
    pub auto_index_enabled: Arc<AtomicBool>,
    watcher: Arc<Mutex<Option<WatcherHandle>>>,
}

impl RuntimeState {
    pub fn new(initial_settings: RuntimeSettings) -> Self {
        let auto_index = initial_settings.auto_index;
        Self {
            settings: Arc::new(RwLock::new(initial_settings)),
            auto_index_enabled: Arc::new(AtomicBool::new(auto_index)),
            watcher: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_auto_index(&self, enabled: bool) {
        self.auto_index_enabled.store(enabled, Ordering::Release);
    }

    pub fn is_auto_index_enabled(&self) -> bool {
        self.auto_index_enabled.load(Ordering::Acquire)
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

        let handle = watcher::start_watcher(
            dir,
            document_service,
            self.auto_index_enabled.clone(),
        )
        .map_err(|e| anyhow::anyhow!("Failed to start watcher on {:?}: {}", dir, e))?;

        let mut guard = self.watcher.lock().await;
        *guard = Some(handle);
        info!(dir = ?dir, auto_index = self.is_auto_index_enabled(), "Active filesystem watcher attached");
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

/// Fast zero-embedding folder preview used to ask the user for indexing consent
/// before committing API calls or DB rows (e.g., when pointing at Downloads).
pub fn preview_folder(dir: &Path) -> Result<FolderPreview> {
    if !dir.exists() || !dir.is_dir() {
        anyhow::bail!("Directory does not exist: {:?}", dir);
    }

    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    let mut truncated = false;
    let mut counts_by_type: BTreeMap<String, usize> = BTreeMap::new();
    let mut sample_files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];

    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(fmt) = SupportedFormat::from_path(&path) else {
                continue;
            };
            total_files += 1;
            if let Ok(meta) = entry.metadata() {
                total_bytes = total_bytes.saturating_add(meta.len());
            }
            *counts_by_type.entry(fmt.as_str().to_string()).or_insert(0) += 1;

            if sample_files.len() < 8 {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                sample_files.push(rel);
            }

            if total_files >= MAX_PREVIEW_FILES {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
    }

    Ok(FolderPreview {
        folder: dir.to_string_lossy().to_string(),
        total_files,
        total_bytes,
        truncated,
        counts_by_type,
        sample_files,
    })
}

/// List supported files on disk under `dir` (capped for responsiveness).
pub fn list_supported_files(dir: &Path, limit: usize) -> Result<Vec<DiscoveredFile>> {
    if !dir.exists() || !dir.is_dir() {
        anyhow::bail!("Directory does not exist: {:?}", dir);
    }

    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let max_items = limit.clamp(1, 2000);

    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(fmt) = SupportedFormat::from_path(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push(DiscoveredFile {
                relative_path: rel,
                file_name: name.to_string(),
                file_type: fmt.as_str().to_string(),
                size_bytes,
                full_path: path.to_string_lossy().to_string(),
            });
            if files.len() >= max_items {
                break;
            }
        }
        if files.len() >= max_items {
            break;
        }
    }

    files.sort_by(|a, b| a.relative_path.to_lowercase().cmp(&b.relative_path.to_lowercase()));
    Ok(files)
}

/// Run a full recursive scan + reconciliation pass (used when user consents to indexing).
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
