use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::cache::RagCache;
use crate::config::AppConfig;
use crate::extractors::{extract_from_bytes, ContentBlock, DocumentSection, SupportedFormat};
use crate::models::chunk::Chunk;
use crate::models::document::Document;
use crate::models::ingestion_job::{
    INGEST_STAGE_EMBEDDING, INGEST_STAGE_EXTRACTING, INGEST_STAGE_STORING,
};
use crate::processing::chunker::chunk_document;
use crate::processing::embedder::{embed_texts_cached, Embedder, EmbedderSettings};
use crate::processing::normalizer::normalize_document;
use crate::repository::{chunk_repository, document_repository};

/// Per-normalized-path async mutex map that prevents concurrent watcher/scan
/// events from racing on or double-embedding the same file.
#[derive(Default)]
pub struct PathLocks {
    inner: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl PathLocks {
    pub async fn lock_path(&self, normalized_path: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = {
            let mut map = self.inner.lock().await;
            map.entry(normalized_path.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        mutex.lock_owned().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestOutcome {
    Ingested,
    Updated,
    Moved,
    Skipped,
}

impl IngestOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            IngestOutcome::Ingested => "ingested",
            IngestOutcome::Updated => "updated",
            IngestOutcome::Moved => "moved",
            IngestOutcome::Skipped => "skipped",
        }
    }
}

/// Coarse progress checkpoints emitted by the ingestion pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestPhase {
    Extracting,
    Embedding,
    Storing,
}

impl IngestPhase {
    pub fn stage(self) -> &'static str {
        match self {
            IngestPhase::Extracting => INGEST_STAGE_EXTRACTING,
            IngestPhase::Embedding => INGEST_STAGE_EMBEDDING,
            IngestPhase::Storing => INGEST_STAGE_STORING,
        }
    }

    pub fn progress(self) -> i32 {
        match self {
            IngestPhase::Extracting => 10,
            IngestPhase::Embedding => 50,
            IngestPhase::Storing => 80,
        }
    }
}

/// Detailed result of a successful ingestion pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestReport {
    pub outcome: IngestOutcome,
    pub document_id: Option<Uuid>,
    pub chunk_count: Option<i32>,
}

#[derive(Clone)]
pub struct DocumentService {
    pool: PgPool,
    embedder: Embedder,
    embedder_settings: EmbedderSettings,
    cache: Arc<RagCache>,
    path_locks: Arc<PathLocks>,
    chunk_size: usize,
    chunk_overlap: usize,
    parser_version: i32,
    max_file_size_bytes: u64,
    extraction_timeout: Duration,
}

impl DocumentService {
    pub fn new(
        pool: PgPool,
        embedder: Embedder,
        config: &AppConfig,
        cache: Arc<RagCache>,
        path_locks: Arc<PathLocks>,
    ) -> Self {
        let embedder_settings = EmbedderSettings {
            model_name: config.embedding_model.clone(),
            expected_dim: config.embedding_dim as usize,
            batch_size: config.embedding_batch_size,
            max_retries: config.embedding_max_retries,
        };

        Self {
            pool,
            embedder,
            embedder_settings,
            cache,
            path_locks,
            chunk_size: config.chunk_size,
            chunk_overlap: config.chunk_overlap,
            parser_version: config.parser_version,
            max_file_size_bytes: config.max_file_size_bytes,
            extraction_timeout: config.extraction_timeout,
        }
    }

    fn embedding_cache_key(&self) -> (&str, i32) {
        (
            self.embedder_settings.model_name.as_str(),
            self.embedder_settings.expected_dim as i32,
        )
    }

    /// Mark the document as failed (which also removes any stale chunks) and
    /// invalidate the retrieval cache so nothing stale is served.
    async fn record_failure(
        &self,
        file_name: &str,
        file_path: &str,
        file_type: Option<&str>,
        message: &str,
    ) {
        if let Err(e) = document_repository::mark_document_failed(
            &self.pool,
            file_name,
            file_path,
            file_type,
            message,
        )
        .await
        {
            warn!(file = %file_name, error = %e, "Failed to mark document as failed");
        }
        self.cache.invalidate_retrieval();
    }

    pub async fn ingest_document(&self, path: &Path) -> Result<IngestOutcome> {
        Ok(self
            .ingest_document_with_progress(path, |_| async {})
            .await?
            .outcome)
    }

    /// Run the full ingestion pipeline, reporting coarse stage/progress
    /// checkpoints via `progress` before each major phase.
    pub async fn ingest_document_with_progress<F, Fut>(
        &self,
        path: &Path,
        progress: F,
    ) -> Result<IngestReport>
    where
        F: Fn(IngestPhase) -> Fut,
        Fut: Future<Output = ()>,
    {
        let format = SupportedFormat::from_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unsupported or ignored file: {:?}", path))?;

        let file_path = normalize_path_str(path);
        let _guard = self.path_locks.lock_path(&file_path).await;

        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| anyhow::anyhow!("Invalid file name: {:?}", path))?
            .to_string();
        let file_type = format.as_str().to_string();

        // 0. Reject oversized files before reading them into memory.
        let file_size = tokio::fs::metadata(path).await?.len();
        if file_size > self.max_file_size_bytes {
            let msg = format!(
                "File '{}' is {:.1} MB, exceeding the {} MB indexing limit",
                file_name,
                file_size as f64 / (1024.0 * 1024.0),
                self.max_file_size_bytes / (1024 * 1024)
            );
            self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                .await;
            anyhow::bail!("{}", msg);
        }

        // 1. Read file once and compute its SHA-256 hash.
        let file_bytes = tokio::fs::read(path).await?;
        let mut hasher = Sha256::new();
        hasher.update(&file_bytes);
        let file_hash = format!("{:x}", hasher.finalize());

        // 2. Skip unchanged documents ONLY when both content hash, parser_version, and indexed status match.
        let existing_at_path =
            document_repository::get_document_by_path(&file_path, &self.pool).await?;
        if let Some(document) = &existing_at_path {
            if document.status == "indexed"
                && document.file_hash.as_deref() == Some(&file_hash)
                && document.parser_version == Some(self.parser_version)
            {
                debug!(file = %file_name, file_type = %file_type, "Document unchanged; skipping");
                return Ok(IngestReport {
                    outcome: IngestOutcome::Skipped,
                    document_id: Some(document.id),
                    chunk_count: None,
                });
            }
        }

        // 3. Detect moved/renamed files by SHA-256 hash so we reuse existing chunks/embeddings!
        if existing_at_path.is_none() {
            let hash_matches =
                document_repository::find_documents_by_hash(&file_hash, &self.pool).await?;
            for candidate in hash_matches {
                if candidate.status == "indexed"
                    && candidate.parser_version == Some(self.parser_version)
                    && !Path::new(&candidate.file_path).exists()
                {
                    document_repository::update_document_location(
                        &self.pool,
                        &candidate.id,
                        &file_name,
                        &file_path,
                        Some(&file_type),
                    )
                    .await?;
                    self.cache.invalidate_retrieval();
                    info!(
                        old_path = %candidate.file_path,
                        new_path = %file_path,
                        "Reused embeddings for moved/renamed document"
                    );
                    return Ok(IngestReport {
                        outcome: IngestOutcome::Moved,
                        document_id: Some(candidate.id),
                        chunk_count: None,
                    });
                }
            }
        }

        info!(
            file = %file_name,
            file_type = %file_type,
            action = if existing_at_path.is_some() { "update" } else { "insert" },
            "Processing document"
        );
        progress(IngestPhase::Extracting).await;

        // Record `processing` status immediately so the Library UI shows live progress.
        let _ = document_repository::mark_document_processing(
            &self.pool,
            &file_name,
            &file_path,
            Some(&file_type),
        )
        .await;

        // 4. Extract, normalize, and chunk off the async runtime thread pool with a
        //    hard timeout so a pathological document cannot hang ingestion forever.
        let chunk_size = self.chunk_size;
        let chunk_overlap = self.chunk_overlap;
        let sidecar_text = if matches!(
            format,
            SupportedFormat::Image | SupportedFormat::Audio | SupportedFormat::Video
        ) {
            load_sidecar_text(path)
        } else {
            None
        };
        let extraction_future = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut extracted = extract_from_bytes(format, &file_bytes)?;
            if let Some(sidecar) = sidecar_text {
                if !sidecar.trim().is_empty() {
                    extracted.sections.push(DocumentSection::new(
                        Some("Sidecar Transcript / Notes".to_string()),
                        None,
                        vec![ContentBlock::Paragraph(sidecar)],
                    ));
                }
            }
            let page_count = if format == SupportedFormat::Pdf {
                // Prefer the authoritative PDF page count (the text extractor may fall
                // back to a single combined blob, which under-reports section count).
                lopdf::Document::load_mem(&file_bytes)
                    .ok()
                    .map(|doc| doc.get_pages().len() as i32)
                    .filter(|count| *count > 0)
                    .or_else(|| Some(extracted.sections.len() as i32))
            } else if matches!(
                format,
                SupportedFormat::Pptx | SupportedFormat::Xlsx
            ) {
                Some(extracted.sections.len() as i32)
            } else {
                None
            };
            let normalized = normalize_document(extracted);
            if normalized.is_empty() {
                anyhow::bail!("No extractable text remained after normalization");
            }
            let chunks = chunk_document(&normalized, chunk_size, chunk_overlap);
            Ok((chunks, page_count))
        });
        let extraction_result = match tokio::time::timeout(self.extraction_timeout, extraction_future)
            .await
        {
            Ok(joined) => joined,
            Err(_) => {
                let msg = format!(
                    "Extraction for '{}' timed out after {}s",
                    file_name,
                    self.extraction_timeout.as_secs()
                );
                self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                    .await;
                anyhow::bail!("{}", msg);
            }
        };

        let (processed_chunks, page_count) = match extraction_result {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let msg = e.to_string();
                self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                    .await;
                return Err(e);
            }
            Err(join_err) => {
                let msg = format!("Extraction task panicked: {}", join_err);
                self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                    .await;
                anyhow::bail!("{}", msg);
            }
        };

        if processed_chunks.is_empty() {
            let msg = format!("Document produced zero chunks: {}", file_name);
            self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                .await;
            anyhow::bail!("{}", msg);
        }

        // 5. Generate embeddings with persistent PostgreSQL cache reuse + retry/backoff.
        progress(IngestPhase::Embedding).await;
        let texts: Vec<String> = processed_chunks.iter().map(|c| c.content.clone()).collect();
        let hashed_embeddings = match embed_texts_cached(
            &self.pool,
            &self.embedder,
            &self.embedder_settings,
            &texts,
        )
        .await
        {
            Ok(res) => res,
            Err(e) => {
                let msg = e.to_string();
                self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                    .await;
                return Err(e);
            }
        };

        if hashed_embeddings.len() != processed_chunks.len() {
            let msg = format!(
                "Embedding count mismatch for {}: got {}, expected {}",
                file_name,
                hashed_embeddings.len(),
                processed_chunks.len()
            );
            self.record_failure(&file_name, &file_path, Some(&file_type), &msg)
                .await;
            anyhow::bail!("{}", msg);
        }

        // 6. Transactionally upsert document metadata and replace chunks.
        progress(IngestPhase::Storing).await;
        let mut tx = self.pool.begin().await?;
        let existing_tx = document_repository::get_document_by_path_tx(&mut tx, &file_path).await?;
        let was_update = existing_tx.is_some();

        let document_id = match existing_tx {
            Some(document) => {
                chunk_repository::delete_chunks_by_document_id_tx(&mut tx, &document.id).await?;

                let updated = Document {
                    id: document.id,
                    file_name: file_name.clone(),
                    file_path: file_path.clone(),
                    file_hash: Some(file_hash),
                    file_type: Some(file_type.clone()),
                    parser_version: Some(self.parser_version),
                    status: "indexed".to_string(),
                    last_error: None,
                    page_count,
                    created_at: document.created_at,
                    updated_at: chrono::Utc::now(),
                };
                document_repository::update_document_tx(&mut tx, &updated).await?;
                document.id
            }
            None => {
                let created = Document {
                    id: Uuid::new_v4(),
                    file_name: file_name.clone(),
                    file_path: file_path.clone(),
                    file_hash: Some(file_hash),
                    file_type: Some(file_type.clone()),
                    parser_version: Some(self.parser_version),
                    status: "indexed".to_string(),
                    last_error: None,
                    page_count,
                    created_at: chrono::Utc::now(),
                    updated_at: chrono::Utc::now(),
                };
                document_repository::insert_document_tx(&mut tx, &created).await?;
                created.id
            }
        };

        let chunk_count = processed_chunks.len();
        for (index, (processed, (content_hash, vector))) in processed_chunks
            .into_iter()
            .zip(hashed_embeddings.into_iter())
            .enumerate()
        {
            let chunk = Chunk {
                id: Uuid::new_v4(),
                document_id,
                chunk_index: index as i32,
                content: processed.content,
                content_hash: Some(content_hash),
                section_label: processed.section_label,
                heading: processed.heading,
                embedding: pgvector::Vector::from(vector),
            };
            chunk_repository::insert_chunk_tx(&mut tx, &chunk).await?;
        }

        tx.commit().await?;
        self.cache.invalidate_retrieval();

        info!(
            file = %file_name,
            file_type = %file_type,
            chunks = chunk_count,
            "Ingestion completed"
        );

        Ok(IngestReport {
            outcome: if was_update {
                IngestOutcome::Updated
            } else {
                IngestOutcome::Ingested
            },
            document_id: Some(document_id),
            chunk_count: Some(chunk_count as i32),
        })
    }

    pub async fn delete_document_by_path(&self, path: &Path) -> Result<u64> {
        let normalized = normalize_path_str(path);
        let _guard = self.path_locks.lock_path(&normalized).await;
        let (model_name, dimension) = self.embedding_cache_key();
        let deleted = document_repository::delete_document_by_path(
            &normalized,
            model_name,
            dimension,
            &self.pool,
        )
        .await?;
        if deleted > 0 {
            self.cache.invalidate_retrieval();
            info!(path = %normalized, "Removed document from database");
        }
        Ok(deleted)
    }

    /// Remove all indexed documents inside a deleted or renamed directory.
    pub async fn delete_documents_under_dir(&self, dir_path: &Path) -> Result<u64> {
        let normalized = normalize_path_str(dir_path);
        let (model_name, dimension) = self.embedding_cache_key();
        let deleted = document_repository::delete_documents_by_path_prefix(
            &normalized,
            model_name,
            dimension,
            &self.pool,
        )
        .await?;
        if deleted > 0 {
            self.cache.invalidate_retrieval();
            info!(dir = %normalized, deleted, "Removed documents under deleted/moved folder");
        }
        Ok(deleted)
    }

    /// Reconcile database rows under `root_dir` against the files currently on disk.
    /// Removes ghost entries (including legacy unnormalized paths) deleted while offline.
    pub async fn reconcile_missing_files(
        &self,
        root_dir: &Path,
        discovered_files: &[PathBuf],
    ) -> Result<usize> {
        let root_prefix = format!("{}/", normalize_path_str(root_dir).trim_end_matches('/'));
        let disk_set: HashSet<String> = discovered_files
            .iter()
            .map(|p| normalize_path_str(p))
            .collect();

        let all_docs = document_repository::get_all_documents(&self.pool).await?;
        let mut removed = 0usize;

        for doc in all_docs {
            let norm_db_path = normalize_path_str(Path::new(&doc.file_path));
            if !norm_db_path.starts_with(&root_prefix) {
                continue;
            }

            // Delete if the file is missing from disk OR if this row uses a stale unnormalized path.
            let is_unnormalized = doc.file_path != norm_db_path;
            let missing_on_disk = !disk_set.contains(&norm_db_path);

            if missing_on_disk || is_unnormalized {
                let _guard = self.path_locks.lock_path(&norm_db_path).await;
                if is_unnormalized || !Path::new(&norm_db_path).exists() {
                    let (model_name, dimension) = self.embedding_cache_key();
                    let count = document_repository::delete_document_by_id(
                        &doc.id,
                        model_name,
                        dimension,
                        &self.pool,
                    )
                    .await?;
                    if count > 0 {
                        removed += 1;
                        warn!(
                            file = %doc.file_name,
                            path = %doc.file_path,
                            unnormalized = is_unnormalized,
                            "Removed stale document row"
                        );
                    }
                }
            }
        }

        if removed > 0 {
            self.cache.invalidate_retrieval();
        }

        Ok(removed)
    }

    /// Delete indexed documents whose source path lies outside `active_root`,
    /// isolating retrieval to the currently watched workspace.
    pub async fn purge_documents_outside(&self, active_root: &Path) -> Result<u64> {
        let root_prefix = format!(
            "{}/",
            normalize_path_str(active_root).trim_end_matches('/')
        );
        let (model_name, dimension) = self.embedding_cache_key();
        let all_docs = document_repository::get_all_documents(&self.pool).await?;
        let mut removed = 0u64;
        for doc in all_docs {
            let norm = normalize_path_str(Path::new(&doc.file_path));
            if norm.starts_with(&root_prefix) {
                continue;
            }
            let count = document_repository::delete_document_by_id(
                &doc.id,
                model_name,
                dimension,
                &self.pool,
            )
            .await?;
            if count > 0 {
                removed += 1;
            }
        }
        if removed > 0 {
            self.cache.invalidate_retrieval();
            info!(removed, root = %root_prefix, "Purged documents outside active workspace");
        }
        Ok(removed)
    }

    /// Count indexed documents that are outside the active workspace.
    pub async fn count_documents_outside(&self, active_root: &Path) -> Result<(u64, u64)> {
        let root_prefix = format!(
            "{}/",
            normalize_path_str(active_root).trim_end_matches('/')
        );
        let all_docs = document_repository::get_all_documents(&self.pool).await?;
        let mut inside = 0u64;
        let mut outside = 0u64;
        for doc in all_docs {
            let norm = normalize_path_str(Path::new(&doc.file_path));
            if norm.starts_with(&root_prefix) {
                inside += 1;
            } else {
                outside += 1;
            }
        }
        Ok((inside, outside))
    }

    pub async fn clear_index(&self) -> Result<u64> {
        let deleted = document_repository::clear_index(&self.pool).await?;
        self.cache.invalidate_retrieval();
        info!(deleted_documents = deleted, "Cleared local search index");
        Ok(deleted)
    }

    pub async fn list_summaries(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        file_type: Option<&str>,
    ) -> Result<Vec<crate::models::document::DocumentSummary>> {
        Ok(document_repository::list_document_summaries(&self.pool, query, status, file_type).await?)
    }

    pub async fn count_by_status(&self) -> Result<(i64, i64, i64)> {
        Ok(document_repository::count_by_status(&self.pool).await?)
    }

    pub async fn delete_document_by_id(&self, id: &Uuid) -> Result<Option<(Document, u64)>> {
        let doc = document_repository::get_document_by_id(id, &self.pool).await?;
        if let Some(ref d) = doc {
            let (model_name, dimension) = self.embedding_cache_key();
            let (_, pruned_cache) = document_repository::delete_document_deep_by_id(
                &d.id,
                model_name,
                dimension,
                &self.pool,
            )
            .await?;
            self.cache.invalidate_retrieval();
            info!(
                file = %d.file_name,
                pruned_embedding_cache = pruned_cache,
                "Deleted document, chunks, embeddings, and orphaned cache entries"
            );
            return Ok(Some((d.clone(), pruned_cache)));
        }
        Ok(None)
    }

    #[allow(dead_code)]
    pub async fn get_all_documents(&self) -> Result<Vec<Document>> {
        Ok(document_repository::get_all_documents(&self.pool).await?)
    }

    pub async fn get_document_by_id(&self, id: &Uuid) -> Result<Option<Document>> {
        Ok(document_repository::get_document_by_id(id, &self.pool).await?)
    }

    pub async fn get_document_chunks(
        &self,
        id: &Uuid,
    ) -> Result<Vec<crate::models::chunk::Chunk>> {
        Ok(chunk_repository::get_chunks_by_document_id(id, &self.pool).await?)
    }
}

fn load_sidecar_text(path: &Path) -> Option<String> {
    let parent = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    let candidates = [
        format!("{}.txt", stem),
        format!("{}.transcript.txt", stem),
        format!("{}.srt", stem),
        format!("{}.vtt", stem),
        format!("{}.md", stem),
    ];
    for name in candidates {
        let candidate = parent.join(name);
        if candidate.is_file() && candidate != path {
            if let Ok(meta) = std::fs::metadata(&candidate) {
                if meta.len() <= 4 * 1024 * 1024 {
                    if let Ok(text) = std::fs::read_to_string(&candidate) {
                        return Some(text);
                    }
                }
            }
        }
    }
    None
}

/// Normalize a path into lowercase forward-slash form, stripping Windows `\\?\` prefixes.
pub fn normalize_path_str(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    stripped.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingest_phases_have_monotonic_progress_and_job_stages() {
        let phases = [
            IngestPhase::Extracting,
            IngestPhase::Embedding,
            IngestPhase::Storing,
        ];
        assert_eq!(phases.map(IngestPhase::stage), ["extracting", "embedding", "storing"]);
        let progress = phases.map(IngestPhase::progress);
        assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(progress.iter().all(|p| (0..=100).contains(p)));
        assert_eq!(IngestOutcome::Ingested.as_str(), "ingested");
        assert_eq!(IngestOutcome::Updated.as_str(), "updated");
        assert_eq!(IngestOutcome::Moved.as_str(), "moved");
        assert_eq!(IngestOutcome::Skipped.as_str(), "skipped");
    }

    #[test]
    fn normalizes_windows_extended_paths_consistently() {
        assert_eq!(
            normalize_path_str(Path::new(r"\\?\C:\Assistant\Docs\Notes.PDF")),
            "c:/assistant/docs/notes.pdf"
        );
        assert_eq!(
            normalize_path_str(Path::new(r"C:\Assistant\Docs\Notes.PDF")),
            "c:/assistant/docs/notes.pdf"
        );
    }
}
