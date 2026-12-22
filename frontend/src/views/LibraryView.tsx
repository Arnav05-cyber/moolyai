import { useCallback, useEffect, useRef, useState } from "react";
import {
  Database,
  FolderOpen,
  PanelRightOpen,
  Search,
  Trash2,
  Undo2,
  Upload,
} from "lucide-react";
import { api } from "../api/client";
import type { DocumentSummary, FolderPreview } from "../api/types";
import { DeleteDocumentModal } from "../components/DeleteDocumentModal";
import { FolderConsentModal } from "../components/FolderConsentModal";
import { StatusBadge } from "../components/StatusBadge";
import { openFolderNative } from "../utils/tauri";

interface LibraryViewProps {
  watchedFolder: string;
  autoIndex: boolean;
  onCountsChange: (processing: number, failed: number) => void;
  onAutoIndexChange: (enabled: boolean) => void;
  onOpenDocument: (path: string, documentId?: string | null) => void;
}

function formatRelativeTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;

  const now = new Date();
  const diffMs = now.getTime() - date.getTime();
  const diffMin = Math.floor(diffMs / 60_000);

  if (diffMin < 1) return "Just now";

  const timeStr = date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
  const isToday = date.toDateString() === now.toDateString();
  if (isToday) return `Today, ${timeStr}`;

  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (date.toDateString() === yesterday.toDateString()) return `Yesterday, ${timeStr}`;

  return date.toLocaleDateString([], { month: "short", day: "numeric" }) + `, ${timeStr}`;
}

export function LibraryView({
  watchedFolder,
  autoIndex,
  onCountsChange,
  onAutoIndexChange,
  onOpenDocument,
}: LibraryViewProps) {
  const [docs, setDocs] = useState<DocumentSummary[]>([]);
  const [filter, setFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState("");
  const [typeFilter, setTypeFilter] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const [backupCount, setBackupCount] = useState(0);
  const [deleteTarget, setDeleteTarget] = useState<DocumentSummary | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [consentPreview, setConsentPreview] = useState<FolderPreview | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const refreshBackups = useCallback(async () => {
    try {
      const list = await api.listBackups();
      setBackupCount(list.length);
    } catch {
      // ignore
    }
  }, []);

  const fetchDocs = useCallback(
    async (query: string, status: string, fileType: string) => {
      try {
        const list = await api.listDocuments({
          q: query,
          status: status || undefined,
          file_type: fileType || undefined,
        });
        setDocs(list);
        setError(null);
        const proc = list.filter((d) => d.status === "processing").length;
        const fail = list.filter((d) => d.status === "failed").length;
        onCountsChange(proc, fail);
      } catch (e) {
        setError(e instanceof Error ? e.message : "Failed to load library");
      } finally {
        setLoading(false);
      }
    },
    [onCountsChange],
  );

  useEffect(() => {
    const timer = setTimeout(() => {
      void fetchDocs(filter, statusFilter, typeFilter);
      void refreshBackups();
    }, filter ? 180 : 0);
    return () => clearTimeout(timer);
  }, [filter, statusFilter, typeFilter, fetchDocs, refreshBackups]);

  const hasProcessing = docs.some((d) => d.status === "processing");
  useEffect(() => {
    if (!hasProcessing) return;
    const interval = setInterval(() => {
      void fetchDocs(filter, statusFilter, typeFilter);
    }, 2000);
    return () => clearInterval(interval);
  }, [hasProcessing, filter, statusFilter, typeFilter, fetchDocs]);

  const handleOpenFolder = async () => {
    try {
      const openedNatively = await openFolderNative(watchedFolder);
      if (!openedNatively) {
        await api.openWatchedFolder();
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not open folder");
    }
  };

  const handleOpenIndexSelector = async () => {
    setError(null);
    try {
      const preview = await api.previewFolder(watchedFolder);
      setConsentPreview(preview);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not scan folder preview");
    }
  };

  const handleUploadFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList);
    if (files.length === 0) return;

    setUploading(true);
    setNotice(null);
    setError(null);
    try {
      const res = await api.uploadDocuments(files);
      const parts: string[] = [];
      if (res.uploaded.length > 0) {
        parts.push(`Queued ${res.uploaded.length} file(s) for indexing`);
      }
      if (res.rejected.length > 0) {
        parts.push(`Skipped unsupported: ${res.rejected.join(", ")}`);
      }
      setNotice(parts.join(" · "));
      setTimeout(() => void fetchDocs(filter, statusFilter, typeFilter), 350);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Upload failed");
    } finally {
      setUploading(false);
    }
  };

  const handleRetry = async (id: string) => {
    try {
      await api.retryDocument(id);
      setDocs((prev) =>
        prev.map((d) =>
          d.id === id ? { ...d, status: "processing", last_error: null } : d,
        ),
      );
      setTimeout(() => void fetchDocs(filter, statusFilter, typeFilter), 500);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Retry failed");
    }
  };

  const handleConfirmDelete = async (deleteFileFromDisk: boolean) => {
    if (!deleteTarget) return;
    setDeleting(true);
    setError(null);
    setNotice(null);
    try {
      const res = await api.deleteDocument(deleteTarget.id, deleteFileFromDisk);
      setNotice(res.message);
      setDeleteTarget(null);
      await fetchDocs(filter, statusFilter, typeFilter);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to delete document");
    } finally {
      setDeleting(false);
    }
  };

  const handleUndo = async () => {
    setUndoing(true);
    setError(null);
    setNotice(null);
    try {
      const res = await api.undoLastAction();
      if (res.status === "undone") {
        setNotice(`Reverted: ${res.summary ?? res.operation_id}`);
      } else {
        setNotice("No recent file edits to undo.");
      }
      await fetchDocs(filter, statusFilter, typeFilter);
      await refreshBackups();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Undo failed");
    } finally {
      setUndoing(false);
    }
  };

  const toRelativePath = (doc: DocumentSummary) => {
    const normDoc = doc.file_path.replace(/\\/g, "/");
    const normRoot = watchedFolder.replace(/\\/g, "/").replace(/\/$/, "");
    if (normDoc.toLowerCase().startsWith(normRoot.toLowerCase() + "/")) {
      return normDoc.slice(normRoot.length + 1);
    }
    return doc.file_name;
  };

  return (
    <div
      className="relative flex h-full flex-col overflow-y-auto bg-[var(--color-surface)] px-10 py-9"
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setDragging(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        if (e.dataTransfer.files.length > 0) {
          void handleUploadFiles(e.dataTransfer.files);
        }
      }}
    >
      {dragging && (
        <div className="pointer-events-none fixed inset-0 z-40 flex items-center justify-center bg-[#013a20]/10 backdrop-blur-[1px]">
          <div className="rounded-2xl border-2 border-dashed border-[var(--color-primary)] bg-[var(--color-surface-bright)] px-10 py-8 text-center shadow-md">
            <Upload className="mx-auto h-7 w-7 text-[var(--color-primary)]" />
            <p className="mt-2 text-[15px] font-medium text-[var(--color-ink)]">
              Drop files to add them to your library
            </p>
            <p className="mt-1 text-[12.5px] text-[var(--color-ink-muted)]">
              PDF, DOCX, TXT, Markdown, PPTX, HTML, XLSX, CSV
            </p>
          </div>
        </div>
      )}

      <div className="mx-auto w-full max-w-[1080px]">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h1 className="text-[24px] font-semibold tracking-tight text-[var(--color-ink)]">
            Library
          </h1>
          <span
            className={`rounded-full border px-2.5 py-0.5 text-[12px] font-medium ${
              autoIndex
                ? "border-[#b9d0c2] bg-[var(--color-secondary-container)] text-[var(--color-primary)]"
                : "border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] text-[var(--color-ink-muted)]"
            }`}
          >
            {autoIndex ? "Auto-indexing ON" : "Manual indexing (browse-only)"}
          </span>
        </div>

        {/* Toolbar */}
        <div className="mt-5 flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <span
              className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-3 py-1.5 font-mono text-[12.5px] text-[var(--color-ink-secondary)]"
              title={watchedFolder}
            >
              {watchedFolder || "C:\\assistant"}
            </span>

            <button
              type="button"
              onClick={() => void handleOpenFolder()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)]"
            >
              <FolderOpen className="h-3.5 w-3.5 text-[var(--color-secondary)]" />
              Open folder
            </button>

            <button
              type="button"
              onClick={() => void handleOpenIndexSelector()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)]"
              title="Choose which files in the watched folder to index & embed"
            >
              <Database className="h-3.5 w-3.5 text-[var(--color-secondary)]" />
              Manage indexing
            </button>

            <input
              ref={fileInputRef}
              type="file"
              multiple
              accept=".pdf,.docx,.txt,.md,.markdown,.pptx,.html,.htm,.xlsx,.csv,.png,.jpg,.jpeg,.gif,.bmp,.tif,.tiff,.webp,.eml,.msg,.mp3,.wav,.m4a,.flac,.ogg,.aac,.mp4,.mov,.mkv,.webm,.avi,.m4v"
              className="hidden"
              onChange={(e) => {
                if (e.target.files) {
                  void handleUploadFiles(e.target.files);
                  e.target.value = "";
                }
              }}
            />
            <button
              type="button"
              disabled={uploading}
              onClick={() => fileInputRef.current?.click()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)] disabled:opacity-50"
            >
              <Upload className="h-3.5 w-3.5 text-[var(--color-secondary)]" />
              {uploading ? "Uploading…" : "Add files"}
            </button>

            {backupCount > 0 && (
              <button
                type="button"
                disabled={undoing}
                onClick={() => void handleUndo()}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                title="Revert the most recent assistant file edit"
              >
                <Undo2 className="h-3.5 w-3.5 text-[var(--color-secondary)]" />
                {undoing ? "Undoing…" : `Undo (${backupCount})`}
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <select
              value={typeFilter}
              onChange={(e) => setTypeFilter(e.target.value)}
              className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1.5 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
              aria-label="Filter by format"
            >
              <option value="">All types</option>
              <option value="pdf">PDF</option>
              <option value="docx">DOCX</option>
              <option value="txt">TXT</option>
              <option value="markdown">Markdown</option>
              <option value="pptx">PPTX</option>
              <option value="html">HTML</option>
              <option value="xlsx">XLSX</option>
              <option value="csv">CSV</option>
              <option value="image">Image</option>
              <option value="eml">EML</option>
              <option value="msg">MSG</option>
              <option value="audio">Audio</option>
              <option value="video">Video</option>
            </select>

            <select
              value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value)}
              className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1.5 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
              aria-label="Filter by status"
            >
              <option value="">All statuses</option>
              <option value="indexed">Indexed</option>
              <option value="processing">Processing</option>
              <option value="failed">Failed</option>
            </select>

            <div className="relative w-52">
              <Search className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-[var(--color-ink-muted)]" />
              <input
                type="text"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Filter by file name…"
                className="w-full rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] py-1.5 pr-3 pl-8 text-[13.5px] text-[var(--color-ink)] placeholder:text-[#8b908c] focus:border-[#9eb4a6] focus:outline-none"
              />
            </div>
          </div>
        </div>

        {notice && (
          <div className="mt-4 rounded-lg border border-[#c7dbd0] bg-[var(--color-secondary-container)] px-4 py-2.5 text-[13px] text-[var(--color-primary)]">
            {notice}
          </div>
        )}

        {error && (
          <div className="mt-4 rounded-lg border border-[#f2c8c8] bg-[var(--color-error-container)] px-4 py-2.5 text-[13px] text-[var(--color-error)]">
            {error}
          </div>
        )}

        {/* Document status table */}
        <div className="mt-5 overflow-hidden rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)]">
          <table className="w-full border-collapse text-left">
            <thead>
              <tr className="border-b border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] text-[12.5px] font-medium text-[var(--color-ink-muted)]">
                <th className="px-5 py-3">File name</th>
                <th className="w-20 px-3 py-3 text-right">Pages</th>
                <th className="w-20 px-3 py-3 text-right">Chunks</th>
                <th className="px-5 py-3">Status</th>
                <th className="w-40 px-4 py-3 text-right">Last updated</th>
                <th className="w-24 px-4 py-3 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--color-outline-variant)]">
              {loading ? (
                <tr>
                  <td
                    colSpan={6}
                    className="px-5 py-10 text-center text-[13.5px] text-[var(--color-ink-muted)]"
                  >
                    Loading library…
                  </td>
                </tr>
              ) : docs.length === 0 ? (
                <tr>
                  <td
                    colSpan={6}
                    className="px-5 py-12 text-center text-[14px] text-[var(--color-ink-muted)]"
                  >
                    {filter || statusFilter || typeFilter
                      ? "No documents match your filters."
                      : "No documents indexed yet. Click 'Manage indexing' to choose files from your folder, or drop files here."}
                  </td>
                </tr>
              ) : (
                docs.map((doc) => (
                  <tr
                    key={doc.id}
                    className="group transition-colors hover:bg-[var(--color-surface-hover)]"
                  >
                    <td className="px-5 py-3.5 text-[14px] font-medium text-[var(--color-ink)]">
                      <button
                        type="button"
                        onClick={() => onOpenDocument(toRelativePath(doc), doc.id)}
                        className="text-left hover:text-[var(--color-primary)] hover:underline"
                        title={doc.file_path}
                      >
                        {doc.file_name}
                      </button>
                    </td>
                    <td className="px-3 py-3.5 text-right font-mono text-[13px] text-[var(--color-ink-muted)]">
                      {doc.page_count ?? "—"}
                    </td>
                    <td className="px-3 py-3.5 text-right font-mono text-[13px] text-[var(--color-ink-muted)]">
                      {doc.chunk_count}
                    </td>
                    <td className="px-5 py-3.5">
                      <StatusBadge
                        status={doc.status}
                        lastError={doc.last_error}
                        onRetry={() => void handleRetry(doc.id)}
                      />
                    </td>
                    <td className="px-4 py-3.5 text-right text-[13px] text-[var(--color-ink-muted)]">
                      {formatRelativeTime(doc.updated_at)}
                    </td>
                    <td className="px-4 py-3.5 text-right">
                      <div className="inline-flex items-center justify-end gap-1">
                        <button
                          type="button"
                          onClick={() => onOpenDocument(toRelativePath(doc), doc.id)}
                          className="rounded p-1.5 text-[var(--color-ink-muted)] hover:bg-[var(--color-surface-container)] hover:text-[var(--color-primary)]"
                          title="Open in side panel"
                        >
                          <PanelRightOpen className="h-4 w-4" />
                        </button>
                        <button
                          type="button"
                          onClick={() => setDeleteTarget(doc)}
                          className="rounded p-1.5 text-[var(--color-ink-muted)] hover:bg-[var(--color-error-container)] hover:text-[var(--color-error)]"
                          title="Delete document, chunks & embeddings from database"
                        >
                          <Trash2 className="h-4 w-4" />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>

      <DeleteDocumentModal
        open={deleteTarget !== null}
        fileName={deleteTarget?.file_name ?? ""}
        filePath={deleteTarget?.file_path ?? ""}
        busy={deleting}
        onCancel={() => setDeleteTarget(null)}
        onConfirm={(deleteFile) => void handleConfirmDelete(deleteFile)}
      />

      <FolderConsentModal
        open={consentPreview !== null}
        folder={watchedFolder}
        preview={consentPreview}
        onClose={() => setConsentPreview(null)}
        onDone={(msg, enabled) => {
          setConsentPreview(null);
          setNotice(msg);
          onAutoIndexChange(enabled);
          setTimeout(() => void fetchDocs(filter, statusFilter, typeFilter), 400);
        }}
      />
    </div>
  );
}
