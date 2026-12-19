import { useEffect, useState } from "react";
import { CheckSquare, Database, FolderSearch, Loader2, Square, X } from "lucide-react";
import { api } from "../api/client";
import type { FolderPreview, WorkspaceFileEntry } from "../api/types";

interface FolderConsentModalProps {
  open: boolean;
  folder: string;
  preview: FolderPreview | null;
  onDone: (message: string, autoIndexEnabled: boolean) => void;
  onClose: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function FolderConsentModal({
  open,
  folder,
  preview,
  onDone,
  onClose,
}: FolderConsentModalProps) {
  const [step, setStep] = useState<"choice" | "select">("choice");
  const [files, setFiles] = useState<WorkspaceFileEntry[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState("");
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setStep("choice");
      setFilter("");
      setSelected(new Set());
      setError(null);
    }
  }, [open, folder]);

  if (!open || !preview) return null;

  const openSelector = async () => {
    setStep("select");
    setLoadingFiles(true);
    setError(null);
    try {
      const list = await api.listWorkspaceFiles();
      setFiles(list);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to list files");
    } finally {
      setLoadingFiles(false);
    }
  };

  const applyChoice = async (mode: "all" | "off" | "selected") => {
    setBusy(true);
    setError(null);
    try {
      const paths = mode === "selected" ? Array.from(selected) : [];
      const res = await api.applyIndexConsent(mode, paths);
      onDone(res.message, mode === "all");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to apply choice");
    } finally {
      setBusy(false);
    }
  };

  const togglePath = (rel: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(rel)) next.delete(rel);
      else next.add(rel);
      return next;
    });
  };

  const typeSummary = Object.entries(preview.counts_by_type)
    .sort((a, b) => b[1] - a[1])
    .map(([t, n]) => `${n} ${t.toUpperCase()}`)
    .join(" · ");

  const filteredFiles = files.filter((f) =>
    f.relative_path.toLowerCase().includes(filter.trim().toLowerCase()),
  );

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-4 backdrop-blur-[1px]">
      <div className="w-full max-w-lg rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6 shadow-xl">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 className="text-[17px] font-semibold text-[var(--color-ink)]">
              Index &amp; embed this folder?
            </h3>
            <p className="mt-1 font-mono text-[12px] text-[var(--color-ink-muted)]">
              {folder}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1 text-[var(--color-ink-muted)] hover:bg-[var(--color-surface-container)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {error && (
          <div className="mt-3 rounded-lg border border-[#f2c8c8] bg-[var(--color-error-container)] px-3 py-2 text-[12.5px] text-[var(--color-error)]">
            {error}
          </div>
        )}

        {step === "choice" ? (
          <>
            <div className="mt-4 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
              <div className="flex items-baseline justify-between gap-2">
                <span className="text-[14px] font-semibold text-[var(--color-ink)]">
                  {preview.total_files}
                  {preview.truncated ? "+" : ""} supported file
                  {preview.total_files === 1 ? "" : "s"} found
                </span>
                <span className="font-mono text-[12px] text-[var(--color-ink-muted)]">
                  {formatBytes(preview.total_bytes)}
                </span>
              </div>
              {typeSummary && (
                <p className="mt-1.5 font-mono text-[11.5px] text-[var(--color-secondary)]">
                  {typeSummary}
                </p>
              )}
              <p className="mt-2.5 text-[12.5px] leading-relaxed text-[var(--color-ink-muted)]">
                Indexing extracts text, sends chunks to Gemini to generate embeddings, and stores them in PostgreSQL. Skip this for large folders like <span className="font-mono">Downloads</span> if you only want Folio to browse or edit files on demand.
              </p>
            </div>

            <div className="mt-5 space-y-2.5">
              <button
                type="button"
                disabled={busy}
                onClick={() => void applyChoice("off")}
                className="flex w-full items-start gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-3.5 text-left transition-colors hover:border-[#b7c5bc] hover:bg-[var(--color-surface)] disabled:opacity-50"
              >
                <FolderSearch className="mt-0.5 h-4 w-4 shrink-0 text-[var(--color-primary)]" />
                <div>
                  <div className="text-[13.5px] font-semibold text-[var(--color-ink)]">
                    Browse &amp; edit only (don't index)
                  </div>
                  <div className="text-[12.5px] text-[var(--color-ink-muted)]">
                    Zero database writes or embedding calls. You can still read, edit, or index individual files anytime.
                  </div>
                </div>
              </button>

              <button
                type="button"
                disabled={busy || preview.total_files === 0}
                onClick={() => void openSelector()}
                className="flex w-full items-start gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-3.5 text-left transition-colors hover:border-[#b7c5bc] hover:bg-[var(--color-surface)] disabled:opacity-50"
              >
                <CheckSquare className="mt-0.5 h-4 w-4 shrink-0 text-[var(--color-secondary)]" />
                <div>
                  <div className="text-[13.5px] font-semibold text-[var(--color-ink)]">
                    Choose specific files to index…
                  </div>
                  <div className="text-[12.5px] text-[var(--color-ink-muted)]">
                    Pick only the documents you want searchable in your knowledge base.
                  </div>
                </div>
              </button>

              <button
                type="button"
                disabled={busy || preview.total_files === 0}
                onClick={() => void applyChoice("all")}
                className="flex w-full items-start gap-3 rounded-lg bg-[var(--color-primary-btn)] p-3.5 text-left text-white transition-colors hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
              >
                <Database className="mt-0.5 h-4 w-4 shrink-0" />
                <div>
                  <div className="text-[13.5px] font-semibold">
                    Index &amp; embed all {preview.total_files}
                    {preview.truncated ? "+" : ""} files
                  </div>
                  <div className="text-[12.5px] text-white/80">
                    Also enables automatic background indexing for new files added here.
                  </div>
                </div>
              </button>
            </div>
          </>
        ) : (
          <>
            <input
              type="text"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="Filter files…"
              className="mt-4 w-full rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-3 py-1.5 text-[13px] focus:border-[#9eb4a6] focus:outline-none"
            />
            <div className="mt-3 max-h-64 overflow-y-auto rounded-lg border border-[var(--color-outline-variant)]">
              {loadingFiles ? (
                <div className="flex items-center justify-center gap-2 py-10 text-[13px] text-[var(--color-ink-muted)]">
                  <Loader2 className="h-4 w-4 animate-spin" />
                  Loading folder contents…
                </div>
              ) : filteredFiles.length === 0 ? (
                <p className="py-8 text-center text-[13px] text-[var(--color-ink-muted)]">
                  No matching files.
                </p>
              ) : (
                <div className="divide-y divide-[var(--color-outline-variant)]">
                  {filteredFiles.map((f) => {
                    const checked = selected.has(f.relative_path);
                    return (
                      <button
                        key={f.relative_path}
                        type="button"
                        onClick={() => togglePath(f.relative_path)}
                        className="flex w-full items-center gap-2.5 px-3 py-2 text-left text-[13px] hover:bg-[var(--color-surface)]"
                      >
                        {checked ? (
                          <CheckSquare className="h-4 w-4 shrink-0 text-[var(--color-primary)]" />
                        ) : (
                          <Square className="h-4 w-4 shrink-0 text-[#9ba19d]" />
                        )}
                        <span className="min-w-0 flex-1 truncate text-[var(--color-ink)]">
                          {f.relative_path}
                        </span>
                        <span className="font-mono text-[11px] uppercase text-[var(--color-ink-muted)]">
                          {f.indexed ? "indexed" : f.file_type}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="mt-4 flex items-center justify-between gap-2">
              <button
                type="button"
                onClick={() => setStep("choice")}
                className="rounded-lg border border-[var(--color-outline-variant)] px-3.5 py-1.5 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)]"
              >
                Back
              </button>
              <button
                type="button"
                disabled={busy || selected.size === 0}
                onClick={() => void applyChoice("selected")}
                className="rounded-lg bg-[var(--color-primary-btn)] px-4 py-1.5 text-[13px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-45"
              >
                {busy ? "Queueing…" : `Index selected (${selected.size})`}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
