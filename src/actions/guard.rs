use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};

pub const BACKUP_DIR_NAME: &str = ".assistant_backups";

/// Strict workspace path sandbox enforcing canonical containment inside `root`.
///
/// Blocks `..` traversal, absolute escapes outside `root`, symlinks/junctions
/// resolving outside `root`, and mutations inside `.assistant_backups/`.
#[derive(Debug, Clone)]
pub struct WorkspaceGuard {
    canonical_root: PathBuf,
    display_root: PathBuf,
}

impl WorkspaceGuard {
    pub fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)
            .with_context(|| format!("Failed to create workspace directory {:?}", root))?;
        let canonical = fs::canonicalize(root)
            .with_context(|| format!("Failed to canonicalize workspace root {:?}", root))?;
        let display_root = strip_windows_prefix(&canonical);

        Ok(Self {
            canonical_root: canonical,
            display_root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.display_root
    }

    /// Resolve a user- or model-supplied path relative to the workspace root
    /// (or validate an absolute path inside it). Requires the path to lie strictly
    /// inside the workspace and NOT inside `.assistant_backups/`.
    pub fn resolve_safe(&self, requested: &str, allow_root: bool) -> Result<PathBuf> {
        let trimmed = requested.trim();
        if trimmed.is_empty() {
            if allow_root {
                return Ok(self.display_root.clone());
            }
            anyhow::bail!("Path must not be empty");
        }

        // Reject Windows extended/UNC prefixes explicitly from external inputs.
        if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
            anyhow::bail!("UNC / extended network paths are not allowed: {}", trimmed);
        }

        let input_path = Path::new(trimmed);
        let candidate = if input_path.is_absolute() {
            input_path.to_path_buf()
        } else {
            self.display_root.join(input_path)
        };

        // Walk to nearest existing ancestor so we can canonicalize non-existent output paths safely.
        let mut existing = candidate.as_path();
        let mut missing_suffix: Vec<std::ffi::OsString> = Vec::new();

        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                anyhow::bail!("Path escapes workspace or has no existing parent: {}", trimmed);
            };
            missing_suffix.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                anyhow::bail!("Path escapes workspace: {}", trimmed);
            };
            existing = parent;
        }

        let canonical_existing = fs::canonicalize(existing)
            .with_context(|| format!("Failed to resolve path {:?}", existing))?;

        let mut resolved = canonical_existing;
        for segment in missing_suffix.into_iter().rev() {
            let seg_path = Path::new(&segment);
            for comp in seg_path.components() {
                match comp {
                    Component::Normal(c) => resolved.push(c),
                    Component::ParentDir => {
                        anyhow::bail!("Parent traversal ('..') is not allowed: {}", trimmed);
                    }
                    _ => anyhow::bail!("Invalid path component in '{}'", trimmed),
                }
            }
        }

        // Enforce containment against canonical root (case-insensitive on Windows).
        if !is_within_root(&resolved, &self.canonical_root) {
            anyhow::bail!(
                "Path '{}' resolves outside the allowed workspace ({:?})",
                trimmed,
                self.display_root
            );
        }

        let display_resolved = strip_windows_prefix(&resolved);

        if !allow_root && same_path(&display_resolved, &self.display_root) {
            anyhow::bail!("Operation cannot target the workspace root directory itself");
        }

        // Protect internal backups from agent reads/writes/deletions.
        if let Ok(rel) = display_resolved.strip_prefix(&self.display_root) {
            if rel.components().any(|c| {
                matches!(c, Component::Normal(os) if os.to_str().is_some_and(|s| s.eq_ignore_ascii_case(BACKUP_DIR_NAME)))
            }) {
                anyhow::bail!("Access to '{}' is prohibited", BACKUP_DIR_NAME);
            }
        }

        Ok(display_resolved)
    }

    pub fn relative_display(&self, path: &Path) -> String {
        let clean = strip_windows_prefix(path);
        clean
            .strip_prefix(&self.display_root)
            .unwrap_or(&clean)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

pub fn strip_windows_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else if let Some(rest) = s.strip_prefix("//?/") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn is_within_root(target: &Path, root: &Path) -> bool {
    let t = normalize_for_compare(target);
    let r = normalize_for_compare(root);
    t == r || t.starts_with(&format!("{}/", r.trim_end_matches('/')))
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize_for_compare(a) == normalize_for_compare(b)
}

fn normalize_for_compare(path: &Path) -> String {
    let raw = strip_windows_prefix(path)
        .to_string_lossy()
        .replace('\\', "/");
    if cfg!(windows) {
        raw.to_lowercase()
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pk_guard_{}_{}", name, uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    #[test]
    fn blocks_traversal_outside_and_backup_dir() {
        let root = temp_workspace("security");
        let guard = WorkspaceGuard::new(&root).expect("guard");

        assert!(guard.resolve_safe("../secret.txt", false).is_err());
        assert!(guard.resolve_safe("sub/../../escape.txt", false).is_err());
        assert!(guard.resolve_safe(r"\\server\share\file.txt", false).is_err());
        assert!(guard.resolve_safe(".assistant_backups/manifest.json", false).is_err());
        assert!(guard.resolve_safe("", false).is_err());
        assert!(guard.resolve_safe("", true).is_ok());

        let allowed = guard.resolve_safe("notes/new_dir/report.pdf", false).expect("valid nested");
        assert!(allowed.to_string_lossy().ends_with("report.pdf"));

        let _ = fs::remove_dir_all(&root);
    }
}
