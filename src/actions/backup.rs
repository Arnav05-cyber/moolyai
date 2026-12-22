use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::guard::{BACKUP_DIR_NAME, WorkspaceGuard};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFileEntry {
    pub original_path: PathBuf,
    pub backup_relative_name: String,
    pub was_deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub operation_id: String,
    pub timestamp: DateTime<Utc>,
    pub tool: String,
    pub summary: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub backed_up_files: Vec<BackupFileEntry>,
    pub created_paths: Vec<PathBuf>,
    pub created_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct UndoResult {
    pub operation_id: String,
    pub summary: String,
    pub restored_paths: Vec<PathBuf>,
    pub removed_created_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct BackupManager {
    backup_root: PathBuf,
    max_operations: usize,
}

impl BackupManager {
    pub fn new(guard: &WorkspaceGuard, max_operations: usize) -> Result<Self> {
        let backup_root = guard.root().join(BACKUP_DIR_NAME);
        fs::create_dir_all(&backup_root)
            .with_context(|| format!("Failed to create backup directory {:?}", backup_root))?;

        Ok(Self {
            backup_root,
            max_operations: max_operations.max(1),
        })
    }

    pub fn begin_operation(&self, tool: &str, summary: &str) -> Result<OperationBackup> {
        self.begin_operation_in_session(tool, summary, None)
    }

    pub fn begin_operation_in_session(
        &self,
        tool: &str,
        summary: &str,
        session_id: Option<&str>,
    ) -> Result<OperationBackup> {
        let id = format!(
            "{}_{}",
            Utc::now().format("%Y%m%dT%H%M%SZ"),
            &Uuid::new_v4().to_string()[..8]
        );
        let op_dir = self.backup_root.join(&id);
        let files_dir = op_dir.join("files");
        fs::create_dir_all(&files_dir)?;

        let manifest = BackupManifest {
            operation_id: id,
            timestamp: Utc::now(),
            tool: tool.to_string(),
            summary: summary.to_string(),
            session_id: session_id.map(|s| s.to_string()),
            backed_up_files: Vec::new(),
            created_paths: Vec::new(),
            created_dirs: Vec::new(),
        };

        Ok(OperationBackup {
            op_dir,
            files_dir,
            manifest,
            max_operations: self.max_operations,
            backup_root: self.backup_root.clone(),
        })
    }

    pub fn list_backups(&self) -> Result<Vec<BackupManifest>> {
        if !self.backup_root.exists() {
            return Ok(Vec::new());
        }

        let mut manifests = Vec::new();
        for entry in fs::read_dir(&self.backup_root)? {
            let entry = entry?;
            let manifest_path = entry.path().join("manifest.json");
            if !manifest_path.is_file() {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&manifest_path) {
                if let Ok(manifest) = serde_json::from_str::<BackupManifest>(&raw) {
                    manifests.push(manifest);
                }
            }
        }

        manifests.sort_by(|a, b| b.operation_id.cmp(&a.operation_id));
        Ok(manifests)
    }

    /// Revert the most recent backed-up operation (restoring overwritten/deleted files
    /// and removing files created during that operation).
    pub fn undo_last(&self) -> Result<Option<UndoResult>> {
        let manifests = self.list_backups()?;
        let Some(latest) = manifests.into_iter().next() else {
            return Ok(None);
        };
        self.undo_manifest(latest).map(Some)
    }

    /// Undo all backup operations belonging to a chat/action session (newest first).
    pub fn undo_session(&self, session_id: &str) -> Result<Vec<UndoResult>> {
        let manifests = self.list_backups()?;
        let mut results = Vec::new();
        for manifest in manifests {
            if manifest.session_id.as_deref() == Some(session_id) {
                results.push(self.undo_manifest(manifest)?);
            }
        }
        Ok(results)
    }

    fn undo_manifest(&self, latest: BackupManifest) -> Result<UndoResult> {
        let op_dir = self.backup_root.join(&latest.operation_id);
        let files_dir = op_dir.join("files");
        let mut restored_paths = Vec::new();
        let mut removed_created_paths = Vec::new();

        // 1. Remove files created by the operation.
        for created in &latest.created_paths {
            if created.is_file() {
                fs::remove_file(created)
                    .with_context(|| format!("Failed to remove created file {:?}", created))?;
                removed_created_paths.push(created.clone());
            }
        }

        // 2. Restore original files that were modified or deleted.
        for entry in &latest.backed_up_files {
            let snapshot_path = files_dir.join(&entry.backup_relative_name);
            if !snapshot_path.is_file() {
                continue;
            }
            if let Some(parent) = entry.original_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&snapshot_path, &entry.original_path).with_context(|| {
                format!(
                    "Failed to restore {:?} from {:?}",
                    entry.original_path, snapshot_path
                )
            })?;
            restored_paths.push(entry.original_path.clone());
        }

        // 3. Remove empty directories created by the operation (deepest first).
        let mut dirs = latest.created_dirs.clone();
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for dir in dirs {
            if dir.is_dir() {
                let _ = fs::remove_dir(&dir); // Ignore if non-empty
            }
        }

        // 4. Remove the consumed backup entry.
        let _ = fs::remove_dir_all(&op_dir);

        self.append_audit(&format!(
            "[{}] UNDO op={} summary=\"{}\"",
            Utc::now().to_rfc3339(),
            latest.operation_id,
            latest.summary
        ));

        Ok(UndoResult {
            operation_id: latest.operation_id,
            summary: latest.summary,
            restored_paths,
            removed_created_paths,
        })
    }

    pub fn append_audit(&self, line: &str) {
        let audit_path = self.backup_root.join("audit.log");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(audit_path) {
            let _ = writeln!(file, "{}", line);
        }
    }
}

pub struct OperationBackup {
    op_dir: PathBuf,
    files_dir: PathBuf,
    manifest: BackupManifest,
    max_operations: usize,
    backup_root: PathBuf,
}

impl OperationBackup {
    pub fn snapshot_file(&mut self, path: &Path, was_deleted: bool) -> Result<()> {
        if !path.is_file() {
            return Ok(());
        }
        let idx = self.manifest.backed_up_files.len();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e))
            .unwrap_or_default();
        let backup_name = format!("orig_{}{}", idx, ext);
        let dest = self.files_dir.join(&backup_name);
        fs::copy(path, &dest)
            .with_context(|| format!("Failed to snapshot {:?} to {:?}", path, dest))?;

        self.manifest.backed_up_files.push(BackupFileEntry {
            original_path: path.to_path_buf(),
            backup_relative_name: backup_name,
            was_deleted,
        });
        Ok(())
    }

    pub fn record_created_file(&mut self, path: &Path) {
        self.manifest.created_paths.push(path.to_path_buf());
    }

    pub fn record_created_dir(&mut self, path: &Path) {
        self.manifest.created_dirs.push(path.to_path_buf());
    }

    pub fn finalize(self) -> Result<String> {
        let id = self.manifest.operation_id.clone();

        // Only persist backup manifest if at least one file/dir change occurred.
        if self.manifest.backed_up_files.is_empty()
            && self.manifest.created_paths.is_empty()
            && self.manifest.created_dirs.is_empty()
        {
            let _ = fs::remove_dir_all(&self.op_dir);
            return Ok(id);
        }

        let manifest_path = self.op_dir.join("manifest.json");
        let json = serde_json::to_string_pretty(&self.manifest)?;
        fs::write(&manifest_path, json)?;

        prune_old_backups(&self.backup_root, self.max_operations);

        let audit_path = self.backup_root.join("audit.log");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(audit_path) {
            let _ = writeln!(
                file,
                "[{}] EXEC op={} tool={} summary=\"{}\"",
                Utc::now().to_rfc3339(),
                self.manifest.operation_id,
                self.manifest.tool,
                self.manifest.summary
            );
        }

        Ok(id)
    }

    pub fn abort(self) {
        let _ = fs::remove_dir_all(&self.op_dir);
    }
}

fn prune_old_backups(backup_root: &Path, max_operations: usize) {
    let Ok(entries) = fs::read_dir(backup_root) else {
        return;
    };

    let mut op_dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
        .collect();

    if op_dirs.len() <= max_operations {
        return;
    }

    // Operation IDs begin with sortable UTC timestamps.
    op_dirs.sort();
    let to_remove = op_dirs.len() - max_operations;
    for dir in op_dirs.into_iter().take(to_remove) {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_restores_modified_and_deleted_and_removes_created() {
        let root = std::env::temp_dir().join(format!("pk_backup_{}", Uuid::new_v4()));
        let guard = WorkspaceGuard::new(&root).expect("guard");
        let backups = BackupManager::new(&guard, 2).expect("backups");

        let mod_file = guard.root().join("notes.txt");
        let del_file = guard.root().join("old.txt");
        let new_file = guard.root().join("created.txt");
        fs::write(&mod_file, "original").expect("write mod");
        fs::write(&del_file, "delete me").expect("write del");

        let mut op = backups.begin_operation("test_op", "mixed changes").expect("begin");
        op.snapshot_file(&mod_file, false).expect("snap mod");
        op.snapshot_file(&del_file, true).expect("snap del");
        op.record_created_file(&new_file);

        fs::write(&mod_file, "updated").expect("modify");
        fs::remove_file(&del_file).expect("delete");
        fs::write(&new_file, "brand new").expect("create");
        op.finalize().expect("finalize");

        let undone = backups.undo_last().expect("undo").expect("some undo");
        assert_eq!(undone.restored_paths.len(), 2);
        assert_eq!(undone.removed_created_paths.len(), 1);
        assert_eq!(fs::read_to_string(&mod_file).unwrap(), "original");
        assert_eq!(fs::read_to_string(&del_file).unwrap(), "delete me");
        assert!(!new_file.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
