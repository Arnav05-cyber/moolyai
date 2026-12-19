import { useCallback, useEffect, useRef, useState } from "react";
import { FolderOpen, Search, Upload } from "lucide-react";
import { api } from "../api/client";
import type { DocumentSummary } from "../api/types";
import { StatusBadge } from "../components/StatusBadge";
import { openFolderNative } from "../utils/tauri";

interface LibraryViewProps {
  watchedFolder: string;
  onCountsChange: (processing: number, failed: number) => void;
}

function formatRelativeTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;

  const now = new Date();
  const diffMs = now.getTime() - date.getTime();
  const diffMin = Math.floor(diffMs / 60_000);

  if (diffMin < 1) return "Just now";

  const timeStr = date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
  const isToday = date.toDateString() === now.toDateString();
  if (isToday) return `Today, ${timeStr}`;

  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (date.toDateString() === yesterday.toDateString()) return `Yesterday, ${timeStr}`;

  return date.toLocaleDateString([], { month: "short", day: "numeric" }) + `, ${timeStr}`;
}

export function LibraryView({ watchedFolder, onCountsChange }: LibraryViewProps) {
  const [docs, setDocs] = useState<DocumentSummary[]>([]);
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [uploading, setUploading] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const fetchDocs = useCallback(
    async (query: string) => {
      try {
        const list = await api.listDocuments({ q: query });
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
      void fetchDocs(filter);
    }, filter ? 180 : 0);
    return () => clearTimeout(timer);
  }, [filter, fetchDocs]);

  // Poll every 2s only while at least one document is actively processing.
  const hasProcessing = docs.some((d) => d.status === "processing");
  useEffect(() => {
    if (!hasProcessing) return;
    const interval = setInterval(() => {
      void fetchDocs(filter);
    }, 2000);
    return () => clearInterval(interval);
  }, [hasProcessing, filter, fetchDocs]);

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
      setTimeout(() => void fetchDocs(filter), 350);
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
        prev.map((d) => (d.id === id ? { ...d, status: "processing", last_error: null } : d)),
      );
      setTimeout(() => void fetchDocs(filter), 500);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Retry failed");
    }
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
      {/* Drag-and-drop overlay */}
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

      <div className="mx-auto w-full max-w-[1040px]">
        <h1 className="text-[24px] font-semibold tracking-tight text-[var(--color-ink)]">
          Library
        </h1>

        {/* Toolbar matching mockup */}
        <div className="mt-5 flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2.5">
            <span
              className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-3 py-1.5 font-mono text-[12.5px] text-[#3a3f3c]"
              title={watchedFolder}
            >
              {watchedFolder || "C:/assistant"}
            </span>

            <button
              type="button"
              onClick={() => void handleOpenFolder()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)]"
            >
              <FolderOpen className="h-3.5 w-3.5 text-[var(--color-secondary)]" />
              Open folder
            </button>

            <input
              ref={fileInputRef}
              type="file"
              multiple
              accept=".pdf,.docx,.txt,.md,.markdown,.pptx,.html,.htm,.xlsx,.csv"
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
          </div>

          <div className="relative w-64">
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
                <th className="w-28 px-4 py-3 text-right">Pages</th>
                <th className="px-5 py-3">Status</th>
                <th className="w-44 px-5 py-3 text-right">Last updated</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--color-outline-variant)]">
              {loading ? (
                <tr>
                  <td colSpan={4} className="px-5 py-10 text-center text-[13.5px] text-[var(--color-ink-muted)]">
                    Loading library…
                  </td>
                </tr>
              ) : docs.length === 0 ? (
                <tr>
                  <td colSpan={4} className="px-5 py-12 text-center text-[14px] text-[var(--color-ink-muted)]">
                    {filter
                      ? "No documents match your filter."
                      : "No documents indexed yet. Drop files here or add them to your watched folder."}
                  </td>
                </tr>
              ) : (
                docs.map((doc) => (
                  <tr
                    key={doc.id}
                    className="transition-colors hover:bg-[#fafaf7]"
                  >
                    <td className="px-5 py-3.5 text-[14px] font-medium text-[var(--color-ink)]">
                      <span title={doc.file_path}>{doc.file_name}</span>
                    </td>
                    <td className="px-4 py-3.5 text-right font-mono text-[13px] text-[var(--color-ink-muted)]">
                      {doc.page_count ?? "—"}
                    </td>
                    <td className="px-5 py-3.5">
                      <StatusBadge
                        status={doc.status}
                        lastError={doc.last_error}
                        onRetry={() => void handleRetry(doc.id)}
                      />
                    </td>
                    <td className="px-5 py-3.5 text-right text-[13.5px] text-[var(--color-ink-muted)]">
                      {formatRelativeTime(doc.updated_at)}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
