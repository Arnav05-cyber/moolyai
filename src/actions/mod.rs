pub mod backup;
pub mod confirm;
pub mod diff;
pub mod doc_ops;
pub mod guard;
pub mod pdf_ops;
pub mod shell_ops;
pub mod templates;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{info, warn};

use crate::extractors::{extract_from_bytes, SupportedFormat};
use crate::services::document_service::DocumentService;

use backup::{BackupManager, UndoResult};
use confirm::{ActionPlan, ConfirmationHandler};
use diff::{new_file_preview, unified_diff};
use guard::WorkspaceGuard;
use pdf_ops::{atomic_write_bytes, PdfInfo};
use shell_ops::CommandOutput;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BatchPatchItem {
    pub path: String,
    pub find: String,
    pub replace: String,
    #[serde(default)]
    pub replace_all: bool,
}

/// Orchestrates all workspace actions with strict sandboxing, preview/diff,
/// explicit user confirmation, automatic backup snapshots, and RAG re-indexing.
#[derive(Clone)]
pub struct ActionService {
    pub guard: Arc<WorkspaceGuard>,
    pub backups: Arc<BackupManager>,
    pub confirmer: Arc<dyn ConfirmationHandler>,
    pub document_service: DocumentService,
    pub shell_timeout: Duration,
    /// Optional tracker collecting relative paths edited/created/inspected during a chat turn.
    pub touched_paths: Arc<tokio::sync::Mutex<Vec<String>>>,
    /// Optional chat/job session id recorded in backup manifests for grouped undo.
    pub session_id: Option<String>,
}

impl ActionService {
    pub fn new(
        guard: Arc<WorkspaceGuard>,
        backups: Arc<BackupManager>,
        confirmer: Arc<dyn ConfirmationHandler>,
        document_service: DocumentService,
        shell_timeout: Duration,
    ) -> Self {
        Self {
            guard,
            backups,
            confirmer,
            document_service,
            shell_timeout,
            touched_paths: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            session_id: None,
        }
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    fn begin_op(&self, tool: &str, summary: &str) -> Result<backup::OperationBackup> {
        self.backups
            .begin_operation_in_session(tool, summary, self.session_id.as_deref())
    }

    pub async fn record_touched(&self, abs_path: &Path) {
        let rel = self.guard.relative_display(abs_path);
        if rel.is_empty() {
            return;
        }
        let mut list = self.touched_paths.lock().await;
        if !list.iter().any(|p| p.eq_ignore_ascii_case(&rel)) {
            list.push(rel);
        }
    }

    pub async fn take_touched_paths(&self) -> Vec<String> {
        std::mem::take(&mut *self.touched_paths.lock().await)
    }

    // ---------- READ-ONLY OPERATIONS ----------

    pub fn list_files(&self, subdir: Option<&str>, extension: Option<&str>) -> Result<Vec<String>> {
        let root = match subdir {
            Some(s) if !s.trim().is_empty() => self.guard.resolve_safe(s, true)?,
            _ => self.guard.root().to_path_buf(),
        };
        if !root.is_dir() {
            anyhow::bail!("Directory does not exist: {:?}", root);
        }

        let ext_filter = extension.map(|e| e.trim_start_matches('.').to_ascii_lowercase());
        let mut results = Vec::new();
        let mut stack = vec![root];

        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with('.') || name.eq_ignore_ascii_case(guard::BACKUP_DIR_NAME) {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if let Some(ref ext) = ext_filter {
                    let matches = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case(ext));
                    if !matches {
                        continue;
                    }
                }
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                results.push(format!("{} ({} bytes)", self.guard.relative_display(&path), size));
            }
        }

        results.sort();
        Ok(results)
    }

    pub fn read_document(&self, path: &str, max_chars: usize) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        if !resolved.is_file() {
            anyhow::bail!("File not found: {}", path);
        }

        let bytes = fs::read(&resolved)?;
        let content = if let Some(format) = SupportedFormat::from_path(&resolved) {
            let extracted = extract_from_bytes(format, &bytes)?;
            doc_ops::extracted_to_markdown(&extracted)
        } else {
            String::from_utf8_lossy(&bytes).to_string()
        };

        let limit = max_chars.clamp(200, 32_000);
        let mut chars = content.chars();
        let snippet: String = chars.by_ref().take(limit).collect();
        if chars.next().is_some() {
            Ok(format!("{}\n\n... [truncated at {} chars]", snippet, limit))
        } else {
            Ok(snippet)
        }
    }

    pub fn resolve_relative(&self, path: &str) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        if !resolved.exists() {
            anyhow::bail!("File not found: {}", path);
        }
        Ok(self.guard.relative_display(&resolved))
    }

    pub fn inspect_pdf(&self, path: &str) -> Result<PdfInfo> {
        let resolved = self.guard.resolve_safe(path, false)?;
        pdf_ops::inspect_pdf(&resolved)
    }

    // ---------- GATED MUTATING OPERATIONS ----------

    async fn require_approval(&self, plan: &ActionPlan) -> Result<()> {
        if self.confirmer.confirm(plan).await {
            Ok(())
        } else {
            self.backups.append_audit(&format!(
                "[{}] REJECT tool={} summary=\"{}\"",
                chrono::Utc::now().to_rfc3339(),
                plan.tool,
                plan.summary
            ));
            anyhow::bail!("Action rejected by user: {}", plan.summary);
        }
    }

    async fn sync_after_write(&self, path: &Path) {
        if SupportedFormat::is_supported_path(path) {
            if let Err(e) = self.document_service.ingest_document(path).await {
                warn!(path = ?path, error = %e, "Failed to re-index file after action");
            }
        }
    }

    async fn sync_after_delete(&self, path: &Path) {
        if SupportedFormat::is_supported_path(path) {
            if let Err(e) = self.document_service.delete_document_by_path(path).await {
                warn!(path = ?path, error = %e, "Failed to remove deleted file from index");
            }
        }
    }

    pub async fn write_text_file(&self, path: &str, content: &str) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        let rel = self.guard.relative_display(&resolved);
        let exists = resolved.is_file();

        let preview = if exists {
            let old = fs::read_to_string(&resolved).unwrap_or_default();
            unified_diff(&rel, &old, content)
        } else {
            new_file_preview(&rel, content)
        };

        let plan = ActionPlan {
            tool: "write_text_file".to_string(),
            summary: format!("{} '{}'", if exists { "Overwrite" } else { "Create" }, rel),
            targets: vec![rel.clone()],
            preview,
            is_destructive: exists,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        if exists {
            backup.snapshot_file(&resolved, false)?;
        } else {
            backup.record_created_file(&resolved);
        }

        if let Err(e) = atomic_write_bytes(&resolved, content.as_bytes()) {
            backup.abort();
            return Err(e);
        }

        let op_id = backup.finalize()?;
        self.record_touched(&resolved).await;
        self.sync_after_write(&resolved).await;
        Ok(format!("Wrote '{}' (backup op: {})", rel, op_id))
    }

    pub async fn replace_in_file(
        &self,
        path: &str,
        find: &str,
        replace: &str,
        replace_all: bool,
    ) -> Result<String> {
        if find.is_empty() {
            anyhow::bail!("Search pattern 'find' must not be empty");
        }
        let resolved = self.guard.resolve_safe(path, false)?;
        let rel = self.guard.relative_display(&resolved);
        let old = fs::read_to_string(&resolved)
            .with_context(|| format!("Failed to read '{}' as UTF-8 text", rel))?;

        let count = old.matches(find).count();
        if count == 0 {
            anyhow::bail!("Text '{}' not found in '{}'", find, rel);
        }

        let new = if replace_all {
            old.replace(find, replace)
        } else {
            old.replacen(find, replace, 1)
        };
        let replaced_count = if replace_all { count } else { 1 };

        let plan = ActionPlan {
            tool: "patch_text_file".to_string(),
            summary: format!("Replace {} occurrence(s) in '{}'", replaced_count, rel),
            targets: vec![rel.clone()],
            preview: unified_diff(&rel, &old, &new),
            is_destructive: true,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        backup.snapshot_file(&resolved, false)?;
        if let Err(e) = atomic_write_bytes(&resolved, new.as_bytes()) {
            backup.abort();
            return Err(e);
        }

        let op_id = backup.finalize()?;
        self.record_touched(&resolved).await;
        self.sync_after_write(&resolved).await;
        Ok(format!(
            "Updated '{}' ({} replacement(s), backup op: {})",
            rel, replaced_count, op_id
        ))
    }

    pub async fn create_directory(&self, path: &str) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        let rel = self.guard.relative_display(&resolved);
        if resolved.is_dir() {
            return Ok(format!("Directory '{}' already exists", rel));
        }

        let plan = ActionPlan {
            tool: "create_directory".to_string(),
            summary: format!("Create folder '{}'", rel),
            targets: vec![rel.clone()],
            preview: format!("mkdir {}", rel),
            is_destructive: false,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        fs::create_dir_all(&resolved)?;
        backup.record_created_dir(&resolved);
        let op_id = backup.finalize()?;
        Ok(format!("Created folder '{}' (backup op: {})", rel, op_id))
    }

    pub async fn move_or_rename(&self, source: &str, destination: &str) -> Result<String> {
        let src = self.guard.resolve_safe(source, false)?;
        let dst = self.guard.resolve_safe(destination, false)?;
        if !src.exists() {
            anyhow::bail!("Source does not exist: {}", source);
        }
        let src_rel = self.guard.relative_display(&src);
        let dst_rel = self.guard.relative_display(&dst);
        let overwrite = dst.is_file();

        let plan = ActionPlan {
            tool: "move_file".to_string(),
            summary: format!("Move '{}' -> '{}'", src_rel, dst_rel),
            targets: vec![src_rel.clone(), dst_rel.clone()],
            preview: format!(
                "{} -> {}{}",
                src_rel,
                dst_rel,
                if overwrite { " (OVERWRITES existing file)" } else { "" }
            ),
            is_destructive: overwrite,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        if src.is_file() {
            backup.snapshot_file(&src, true)?;
        }
        if overwrite {
            backup.snapshot_file(&dst, false)?;
        } else {
            backup.record_created_file(&dst);
        }

        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&src, &dst).or_else(|_| -> Result<()> {
            fs::copy(&src, &dst)?;
            fs::remove_file(&src)?;
            Ok(())
        })?;

        let op_id = backup.finalize()?;
        // Ingest new location first so SHA-256 move reuse preserves embeddings!
        self.record_touched(&dst).await;
        self.sync_after_write(&dst).await;
        self.sync_after_delete(&src).await;

        Ok(format!(
            "Moved '{}' -> '{}' (backup op: {})",
            src_rel, dst_rel, op_id
        ))
    }

    pub async fn copy_file(&self, source: &str, destination: &str) -> Result<String> {
        let src = self.guard.resolve_safe(source, false)?;
        let dst = self.guard.resolve_safe(destination, false)?;
        if !src.is_file() {
            anyhow::bail!("Source file not found: {}", source);
        }
        let src_rel = self.guard.relative_display(&src);
        let dst_rel = self.guard.relative_display(&dst);
        let overwrite = dst.is_file();

        let plan = ActionPlan {
            tool: "copy_file".to_string(),
            summary: format!("Copy '{}' -> '{}'", src_rel, dst_rel),
            targets: vec![src_rel.clone(), dst_rel.clone()],
            preview: format!(
                "copy {} -> {}{}",
                src_rel,
                dst_rel,
                if overwrite { " (OVERWRITES existing file)" } else { "" }
            ),
            is_destructive: overwrite,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        if overwrite {
            backup.snapshot_file(&dst, false)?;
        } else {
            backup.record_created_file(&dst);
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)?;
        let op_id = backup.finalize()?;
        self.record_touched(&dst).await;
        self.sync_after_write(&dst).await;
        Ok(format!(
            "Copied '{}' -> '{}' (backup op: {})",
            src_rel, dst_rel, op_id
        ))
    }

    pub async fn delete_file(&self, path: &str) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        if !resolved.is_file() {
            anyhow::bail!("File not found: {}", path);
        }
        let rel = self.guard.relative_display(&resolved);
        let size = fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0);

        let plan = ActionPlan {
            tool: "delete_file".to_string(),
            summary: format!("Delete '{}' (recoverable via /undo)", rel),
            targets: vec![rel.clone()],
            preview: format!("Remove file '{}' ({} bytes). A backup snapshot will be saved.", rel, size),
            is_destructive: true,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        backup.snapshot_file(&resolved, true)?;
        fs::remove_file(&resolved)?;
        let op_id = backup.finalize()?;
        self.sync_after_delete(&resolved).await;
        Ok(format!(
            "Deleted '{}' (backed up as op: {}; use /undo to restore)",
            rel, op_id
        ))
    }

    pub async fn execute_pdf_op(
        &self,
        op_name: &str,
        summary: String,
        targets: Vec<PathBuf>,
        output_path: PathBuf,
        preview: String,
        is_destructive: bool,
        run: impl FnOnce(&Path) -> Result<String> + Send + 'static,
    ) -> Result<String> {
        let out_rel = self.guard.relative_display(&output_path);
        let target_rels: Vec<String> = targets
            .iter()
            .map(|p| self.guard.relative_display(p))
            .collect();

        let plan = ActionPlan {
            tool: op_name.to_string(),
            summary,
            targets: target_rels,
            preview,
            is_destructive,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        if output_path.is_file() {
            backup.snapshot_file(&output_path, false)?;
        } else {
            backup.record_created_file(&output_path);
        }

        let out_clone = output_path.clone();
        let outcome = tokio::task::spawn_blocking(move || run(&out_clone)).await?;
        let message = match outcome {
            Ok(msg) => msg,
            Err(e) => {
                backup.abort();
                return Err(e);
            }
        };

        let op_id = backup.finalize()?;
        self.record_touched(&output_path).await;
        self.sync_after_write(&output_path).await;
        Ok(format!("{} -> '{}' (backup op: {})", message, out_rel, op_id))
    }

    pub async fn create_document(
        &self,
        path: &str,
        title: &str,
        markdown_content: &str,
    ) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let rel = self.guard.relative_display(&resolved);
        let preview = new_file_preview(&rel, markdown_content);
        let title_owned = title.to_string();
        let body_owned = markdown_content.to_string();

        match ext.as_str() {
            "pdf" => {
                self.execute_pdf_op(
                    "create_document",
                    format!("Create PDF '{}'", rel),
                    vec![resolved.clone()],
                    resolved,
                    preview,
                    false,
                    move |out| {
                        let pages = pdf_ops::create_pdf_from_text(&title_owned, &body_owned, out)?;
                        Ok(format!("Created PDF ({} page(s))", pages))
                    },
                )
                .await
            }
            "docx" => {
                self.execute_pdf_op(
                    "create_document",
                    format!("Create DOCX '{}'", rel),
                    vec![resolved.clone()],
                    resolved,
                    preview,
                    false,
                    move |out| {
                        doc_ops::create_docx_from_markdown(&title_owned, &body_owned, out)?;
                        Ok("Created DOCX".to_string())
                    },
                )
                .await
            }
            "html" | "htm" => {
                let html = doc_ops::markdown_to_html(&title_owned, &body_owned);
                self.write_text_file(path, &html).await
            }
            "md" | "markdown" | "txt" => self.write_text_file(path, &body_owned).await,
            other => anyhow::bail!(
                "Unsupported document extension '{}'. Use .pdf, .docx, .html, .md, or .txt",
                other
            ),
        }
    }

    pub async fn create_spreadsheet(
        &self,
        path: &str,
        sheet_name: &str,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    ) -> Result<String> {
        let resolved = self.guard.resolve_safe(path, false)?;
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let rel = self.guard.relative_display(&resolved);

        let mut preview = format!("Headers: {}\nRows: {}", headers.join(" | "), rows.len());
        for row in rows.iter().take(5) {
            preview.push_str(&format!("\n  {}", row.join(" | ")));
        }
        if rows.len() > 5 {
            preview.push_str(&format!("\n  ... ({} more rows)", rows.len() - 5));
        }

        let sheet = sheet_name.to_string();
        let row_count = rows.len();

        match ext.as_str() {
            "xlsx" => {
                self.execute_pdf_op(
                    "create_spreadsheet",
                    format!("Create XLSX '{}' ({} rows)", rel, row_count),
                    vec![resolved.clone()],
                    resolved,
                    preview,
                    false,
                    move |out| {
                        doc_ops::create_xlsx(&sheet, &headers, &rows, out)?;
                        Ok(format!("Created XLSX ({} rows)", row_count))
                    },
                )
                .await
            }
            "csv" => {
                self.execute_pdf_op(
                    "create_spreadsheet",
                    format!("Create CSV '{}' ({} rows)", rel, row_count),
                    vec![resolved.clone()],
                    resolved,
                    preview,
                    false,
                    move |out| {
                        doc_ops::create_csv(&headers, &rows, out)?;
                        Ok(format!("Created CSV ({} rows)", row_count))
                    },
                )
                .await
            }
            other => anyhow::bail!("Unsupported spreadsheet extension '{}'. Use .xlsx or .csv", other),
        }
    }

    pub async fn convert_file(&self, source: &str, target: &str) -> Result<String> {
        let src = self.guard.resolve_safe(source, false)?;
        let dst = self.guard.resolve_safe(target, false)?;
        if !src.is_file() {
            anyhow::bail!("Source file not found: {}", source);
        }
        let src_rel = self.guard.relative_display(&src);
        let dst_rel = self.guard.relative_display(&dst);
        let overwrite = dst.is_file();

        let src_clone = src.clone();
        self.execute_pdf_op(
            "convert_document",
            format!("Convert '{}' -> '{}'", src_rel, dst_rel),
            vec![src, dst.clone()],
            dst,
            format!(
                "Convert {} -> {}{}",
                src_rel,
                dst_rel,
                if overwrite { " (OVERWRITES existing file)" } else { "" }
            ),
            overwrite,
            move |out| doc_ops::convert_document(&src_clone, out),
        )
        .await
    }

    /// Apply multiple search-and-replace edits across files as a single reviewed
    /// batch (one combined diff preview, one approval, one backup operation).
    pub async fn batch_patch(&self, edits: Vec<BatchPatchItem>) -> Result<String> {
        if edits.is_empty() {
            anyhow::bail!("No edits provided");
        }
        struct PreparedEdit {
            resolved: PathBuf,
            rel: String,
            old: String,
            new: String,
            count: usize,
        }
        let mut prepared = Vec::with_capacity(edits.len());
        let mut previews = Vec::new();
        for edit in edits {
            if edit.find.is_empty() {
                anyhow::bail!("Search pattern 'find' must not be empty for '{}'", edit.path);
            }
            let resolved = self.guard.resolve_safe(&edit.path, false)?;
            let rel = self.guard.relative_display(&resolved);
            let old = fs::read_to_string(&resolved)
                .with_context(|| format!("Failed to read '{}' as UTF-8 text", rel))?;
            let count = old.matches(&edit.find).count();
            if count == 0 {
                anyhow::bail!("Text '{}' not found in '{}'", edit.find, rel);
            }
            let new = if edit.replace_all {
                old.replace(&edit.find, &edit.replace)
            } else {
                old.replacen(&edit.find, &edit.replace, 1)
            };
            previews.push(unified_diff(&rel, &old, &new));
            prepared.push(PreparedEdit {
                resolved,
                rel,
                old,
                new,
                count: if edit.replace_all { count } else { 1 },
            });
        }

        let targets: Vec<String> = prepared.iter().map(|p| p.rel.clone()).collect();
        let plan = ActionPlan {
            tool: "batch_patch_text_files".to_string(),
            summary: format!("Apply batch edits to {} file(s)", prepared.len()),
            targets,
            preview: previews.join("\n\n====================\n\n"),
            is_destructive: true,
        };
        self.require_approval(&plan).await?;

        let mut backup = self.begin_op(&plan.tool, &plan.summary)?;
        for item in &prepared {
            backup.snapshot_file(&item.resolved, false)?;
        }
        for item in &prepared {
            if let Err(e) = atomic_write_bytes(&item.resolved, item.new.as_bytes()) {
                backup.abort();
                return Err(e);
            }
        }
        let op_id = backup.finalize()?;

        let mut total_replacements = 0usize;
        let mut names = Vec::new();
        for item in &prepared {
            let _ = &item.old;
            total_replacements += item.count;
            names.push(item.rel.clone());
            self.record_touched(&item.resolved).await;
            self.sync_after_write(&item.resolved).await;
        }
        Ok(format!(
            "Updated {} file(s) ({} replacement(s): {}; backup op: {})",
            prepared.len(),
            total_replacements,
            names.join(", "),
            op_id
        ))
    }

    pub async fn create_from_template(
        &self,
        template_id: &str,
        path: &str,
        title: &str,
        date: &str,
        attendees: &str,
        context: &str,
    ) -> Result<String> {
        let markdown = templates::render_template(template_id, title, date, attendees, context)?;
        self.create_document(path, title, &markdown).await
    }

    pub async fn run_command(
        &self,
        program: &str,
        args: &[String],
        use_shell: bool,
        cwd: Option<&str>,
    ) -> Result<CommandOutput> {
        let resolved_cwd = match cwd {
            Some(dir) if !dir.trim().is_empty() => self.guard.resolve_safe(dir, true)?,
            _ => self.guard.root().to_path_buf(),
        };
        if !resolved_cwd.is_dir() {
            anyhow::bail!("Working directory does not exist: {:?}", resolved_cwd);
        }

        // Guard against the LLM repeating the executable name as args[0] (e.g. `grep grep -n ...`).
        let deduped_args: Vec<String> = if !use_shell
            && !args.is_empty()
            && args[0].eq_ignore_ascii_case(program.trim())
        {
            args[1..].to_vec()
        } else {
            args.to_vec()
        };

        let cwd_rel = self.guard.relative_display(&resolved_cwd);
        let cwd_label = if cwd_rel.is_empty() {
            self.guard.root().to_string_lossy().to_string()
        } else {
            cwd_rel
        };

        let cmd_display = if use_shell {
            format!("[shell] {}", program)
        } else if deduped_args.is_empty() {
            program.to_string()
        } else {
            format!("{} {}", program, deduped_args.join(" "))
        };

        let plan = ActionPlan {
            tool: "run_command".to_string(),
            summary: format!("Execute command inside '{}'", cwd_label),
            targets: vec![cwd_label],
            preview: format!(
                "Command: {}\nWorking Dir: {:?}\nTimeout: {}s\n(Sensitive env vars such as API keys & DATABASE_URL are stripped.)",
                cmd_display,
                resolved_cwd,
                self.shell_timeout.as_secs()
            ),
            is_destructive: true,
        };
        self.require_approval(&plan).await?;

        info!(command = %cmd_display, cwd = ?resolved_cwd, "Executing approved sandboxed command");
        let output = shell_ops::run_sandboxed_command(
            program,
            &deduped_args,
            use_shell,
            &resolved_cwd,
            self.shell_timeout,
        )
        .await?;

        self.backups.append_audit(&format!(
            "[{}] SHELL exit={:?} timeout={} cmd=\"{}\"",
            chrono::Utc::now().to_rfc3339(),
            output.exit_code,
            output.timed_out,
            cmd_display
        ));

        Ok(output)
    }

    pub async fn undo_last(&self) -> Result<Option<UndoResult>> {
        let Some(result) = self.backups.undo_last()? else {
            return Ok(None);
        };

        for path in &result.removed_created_paths {
            self.sync_after_delete(path).await;
        }
        for path in &result.restored_paths {
            self.sync_after_write(path).await;
        }

        Ok(Some(result))
    }

    /// Undo every operation recorded under a chat/action session.
    pub async fn undo_session(&self, session_id: &str) -> Result<Vec<UndoResult>> {
        let results = self.backups.undo_session(session_id)?;
        for result in &results {
            for path in &result.removed_created_paths {
                self.sync_after_delete(path).await;
            }
            for path in &result.restored_paths {
                self.sync_after_write(path).await;
            }
        }
        Ok(results)
    }
}
