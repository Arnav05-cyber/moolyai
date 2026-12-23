import { useEffect, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { normalizeMathDelimiters } from "../lib/markdown";
import {
  Check,
  Code2,
  Eye,
  FileDiff,
  FileText,
  Layers,
  Loader2,
  RefreshCw,
  Save,
  X,
} from "lucide-react";
import { api } from "../api/client";
import type {
  ChunkPreview,
  CitationFocus,
  PendingApproval,
  WorkspaceContent,
} from "../api/types";

export type PanelTab = "preview" | "edit" | "diff" | "chunks";

interface DocumentPanelProps {
  /** Relative path inside watched folder (or filename fallback). */
  filePath: string;
  /** Optional DB document ID to load stored chunks/embeddings metadata. */
  documentId?: string | null;
  /** Cited chunk/page context when opened from a chat citation. */
  citation?: CitationFocus | null;
  /** Incremented after edits so iframe/content reload cleanly. */
  revision: number;
  /** Optional pending approval matching this file for live Diff view. */
  pendingApproval?: PendingApproval | null;
  onDecideApproval?: (approvalId: string, approve: boolean) => Promise<void>;
  onSaved?: (path: string) => void;
  onClose: () => void;
}

export function DocumentPanel({
  filePath,
  documentId,
  citation,
  revision,
  pendingApproval,
  onDecideApproval,
  onSaved,
  onClose,
}: DocumentPanelProps) {
  const [content, setContent] = useState<WorkspaceContent | null>(null);
  const [chunks, setChunks] = useState<ChunkPreview[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<PanelTab>(
    pendingApproval ? "diff" : citation && documentId ? "chunks" : "preview",
  );
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [savedNotice, setSavedNotice] = useState<string | null>(null);
  const [localVersion, setLocalVersion] = useState(Date.now());
  const [deciding, setDeciding] = useState(false);

  const load = async () => {
    setLoading(true);
    setError(null);
    try {
      const data = await api.getWorkspaceContent(filePath);
      setContent(data);
      setDraft(data.raw_text ?? "");
      setLocalVersion(Date.now());
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to load document");
      setContent(null);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, [filePath, revision]);

  useEffect(() => {
    if (pendingApproval) {
      setTab("diff");
    } else if (tab === "diff") {
      setTab("preview");
    }
  }, [pendingApproval?.id]);

  useEffect(() => {
    if (citation) {
      setTab(documentId ? "chunks" : "preview");
    }
  }, [citation?.chunkId, citation?.chunkIndex, documentId]);

  useEffect(() => {
    if (tab !== "chunks" || !citation || citation.chunkIndex == null) return;
    const target = window.document.getElementById(
      `folio-chunk-${citation.chunkIndex}`,
    );
    if (target) {
      target.scrollIntoView({ block: "center", behavior: "smooth" });
    }
  }, [tab, citation?.chunkIndex, chunks.length]);

  useEffect(() => {
    if (!documentId) {
      setChunks([]);
      return;
    }
    let cancelled = false;
    api
      .getDocument(documentId)
      .then((detail) => {
        if (!cancelled) setChunks(detail.chunks);
      })
      .catch(() => {
        if (!cancelled) setChunks([]);
      });
    return () => {
      cancelled = true;
    };
  }, [documentId, revision]);

  const handleSave = async () => {
    if (!content?.editable) return;
    setSaving(true);
    setError(null);
    setSavedNotice(null);
    try {
      await api.saveWorkspaceContent(content.path, draft);
      setContent((prev) => (prev ? { ...prev, raw_text: draft } : prev));
      setSavedNotice("Saved (backup created)");
      setTimeout(() => setSavedNotice(null), 2500);
      onSaved?.(content.path);
      void load();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to save file");
    } finally {
      setSaving(false);
    }
  };

  const handleApproval = async (approve: boolean) => {
    if (!pendingApproval || !onDecideApproval) return;
    setDeciding(true);
    try {
      await onDecideApproval(pendingApproval.id, approve);
    } finally {
      setDeciding(false);
    }
  };

  const isDirty = content?.editable && draft !== (content.raw_text ?? "");
  const isPdf = content?.file_type === "pdf";
  const isImage = content?.file_type === "image";
  const isAudio = content?.file_type === "audio";
  const isVideo = content?.file_type === "video";

  return (
    <aside className="flex h-full w-[46%] min-w-[360px] max-w-[700px] shrink-0 flex-col border-l border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)]">
      {/* Header */}
      <div className="flex items-center justify-between gap-2 border-b border-[var(--color-outline-variant)] px-4 py-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-[var(--color-surface-container)] text-[var(--color-primary)]">
            <FileText className="h-4 w-4" />
          </span>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h2 className="truncate text-[13.5px] font-semibold text-[var(--color-ink)]">
                {content?.file_name ?? filePath.split(/[/\\]/).pop()}
              </h2>
              {content?.file_type && (
                <span className="rounded bg-[var(--color-surface-container)] px-1.5 py-0.5 font-mono text-[10.5px] uppercase text-[var(--color-secondary)]">
                  {content.file_type}
                </span>
              )}
              {content?.page_count ? (
                <span className="font-mono text-[11px] text-[var(--color-ink-muted)]">
                  {content.page_count}p
                </span>
              ) : null}
            </div>
            <p className="truncate font-mono text-[11px] text-[var(--color-ink-muted)]">
              {content?.path ?? filePath}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => void load()}
            className="rounded-lg p-1.5 text-[var(--color-ink-muted)] hover:bg-[var(--color-surface-container)] hover:text-[var(--color-ink)]"
            title="Reload document"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1.5 text-[var(--color-ink-muted)] hover:bg-[var(--color-surface-container)] hover:text-[var(--color-ink)]"
            title="Close panel"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {/* Mode tabs */}
      <div className="flex items-center justify-between border-b border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-3 py-1.5">
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setTab("preview")}
            className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
              tab === "preview"
                ? "bg-[var(--color-surface-active)] text-[var(--color-ink)]"
                : "text-[var(--color-ink-muted)] hover:text-[var(--color-ink)]"
            }`}
          >
            <Eye className="h-3.5 w-3.5" />
            Preview
          </button>

          {content?.editable && (
            <button
              type="button"
              onClick={() => setTab("edit")}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
                tab === "edit"
                  ? "bg-[var(--color-surface-active)] text-[var(--color-ink)]"
                  : "text-[var(--color-ink-muted)] hover:text-[var(--color-ink)]"
              }`}
            >
              <Code2 className="h-3.5 w-3.5" />
              Edit{isDirty ? " •" : ""}
            </button>
          )}

          {pendingApproval && (
            <button
              type="button"
              onClick={() => setTab("diff")}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
                tab === "diff"
                  ? "bg-[var(--color-secondary-container)] text-[var(--color-primary)]"
                  : "text-[var(--color-primary)] hover:bg-[var(--color-secondary-container)]/60"
              }`}
            >
              <FileDiff className="h-3.5 w-3.5" />
              Proposed Changes
            </button>
          )}

          {documentId && (
            <button
              type="button"
              onClick={() => setTab("chunks")}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
                tab === "chunks"
                  ? "bg-[var(--color-surface-active)] text-[var(--color-ink)]"
                  : "text-[var(--color-ink-muted)] hover:text-[var(--color-ink)]"
              }`}
            >
              <Layers className="h-3.5 w-3.5" />
              Chunks{chunks.length > 0 ? ` (${chunks.length})` : ""}
            </button>
          )}
        </div>

        {tab === "edit" && content?.editable && (
          <div className="flex items-center gap-2">
            {savedNotice && (
              <span className="text-[11.5px] font-medium text-[var(--color-primary)]">
                {savedNotice}
              </span>
            )}
            <button
              type="button"
              disabled={!isDirty || saving}
              onClick={() => void handleSave()}
              className="inline-flex items-center gap-1 rounded-md bg-[var(--color-primary-btn)] px-2.5 py-1 text-[12px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-40"
            >
              <Save className="h-3 w-3" />
              {saving ? "Saving…" : "Save"}
            </button>
          </div>
        )}
      </div>

      {/* Body */}
      <div className="flex-1 overflow-auto">
        {error && (
          <div className="m-4 rounded-lg border border-[#f2c8c8] bg-[var(--color-error-container)] px-3.5 py-2.5 text-[13px] text-[var(--color-error)]">
            {error}
          </div>
        )}

        {citation && !loading && (
          <div className="mx-4 mt-4 rounded-lg border border-[var(--color-primary)]/35 bg-[var(--color-secondary-container)]/55 p-3.5">
            <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] font-medium text-[var(--color-primary)]">
              <span className="rounded bg-[var(--color-surface-bright)] px-1.5 py-0.5">
                Cited source
              </span>
              {citation.pageNumber != null && <span>p. {citation.pageNumber}</span>}
              {citation.sectionLabel && <span>{citation.sectionLabel}</span>}
              {citation.heading && (
                <span className="font-sans font-normal text-[var(--color-ink-secondary)]">
                  {citation.heading}
                </span>
              )}
              {citation.chunkIndex != null && (
                <span className="text-[var(--color-ink-muted)]">
                  chunk #{citation.chunkIndex}
                </span>
              )}
              {documentId && (
                <button
                  type="button"
                  onClick={() => setTab("chunks")}
                  className="ml-auto rounded px-1.5 py-0.5 text-[11px] underline-offset-2 hover:underline"
                >
                  View highlighted chunk
                </button>
              )}
            </div>
            {citation.excerpt && (
              <p className="mt-2 whitespace-pre-wrap text-[12.5px] leading-relaxed text-[var(--color-ink-secondary)]">
                "{citation.excerpt.trim()}"
              </p>
            )}
          </div>
        )}

        {tab === "diff" && pendingApproval ? (
          <div className="flex h-full flex-col p-4">
            <div className="mb-3">
              <div className="flex items-center gap-2">
                <span className="text-[13.5px] font-semibold text-[var(--color-ink)]">
                  {pendingApproval.summary}
                </span>
                <span className="rounded bg-[var(--color-surface-container)] px-1.5 py-0.5 font-mono text-[10.5px] text-[var(--color-secondary)]">
                  {pendingApproval.tool}
                </span>
              </div>
              <p className="mt-1 font-mono text-[11.5px] text-[var(--color-ink-muted)]">
                {pendingApproval.targets.join(" · ")}
              </p>
            </div>

            <pre className="flex-1 overflow-auto rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-code)] p-3.5 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-[var(--color-ink-secondary)]">
              {pendingApproval.preview}
            </pre>

            {onDecideApproval && (
              <div className="mt-3 flex items-center justify-end gap-2">
                <button
                  type="button"
                  disabled={deciding}
                  onClick={() => void handleApproval(false)}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-1.5 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                >
                  <X className="h-3.5 w-3.5" />
                  Reject
                </button>
                <button
                  type="button"
                  disabled={deciding}
                  onClick={() => void handleApproval(true)}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 py-1.5 text-[13px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
                >
                  <Check className="h-3.5 w-3.5" />
                  {deciding ? "Applying…" : "Approve & Apply"}
                </button>
              </div>
            )}
          </div>
        ) : tab === "chunks" ? (
          <div className="space-y-3 p-4">
            {chunks.length === 0 ? (
              <p className="py-8 text-center text-[13.5px] text-[var(--color-ink-muted)]">
                No indexed chunks stored for this document.
              </p>
            ) : (
              chunks.map((c) => {
                const isCited = citation?.chunkIndex != null && citation.chunkIndex === c.chunk_index;
                return (
                <div
                  key={c.chunk_index}
                  id={`folio-chunk-${c.chunk_index}`}
                  className={`rounded-lg border p-3.5 transition-colors ${
                    isCited
                      ? "border-[var(--color-primary)]/50 bg-[var(--color-secondary-container)]/45 ring-2 ring-[var(--color-primary)]/15"
                      : "border-[var(--color-outline-variant)] bg-[var(--color-surface)]"
                  }`}
                >
                  <div className="mb-1.5 flex flex-wrap items-center gap-2 font-mono text-[11.5px] text-[var(--color-primary)]">
                    <span>Chunk #{c.chunk_index}</span>
                    {c.section_label && (
                      <span className="rounded bg-[var(--color-secondary-container)] px-1.5 py-0.5">
                        {c.section_label}
                      </span>
                    )}
                    {c.heading && (
                      <span className="text-[var(--color-ink-muted)]">{c.heading}</span>
                    )}
                  </div>
                  <p className="whitespace-pre-wrap text-[12.5px] leading-relaxed text-[var(--color-ink-secondary)]">
                    {c.content}
                  </p>
                </div>
                );
              })
            )}
          </div>
        ) : loading ? (
          <div className="flex h-full items-center justify-center gap-2 text-[13.5px] text-[var(--color-ink-muted)]">
            <Loader2 className="h-4 w-4 animate-spin text-[var(--color-primary)]" />
            Loading document…
          </div>
        ) : tab === "edit" && content?.editable ? (
          <textarea
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            spellCheck={false}
            className="h-full w-full resize-none bg-[var(--color-surface-bright)] p-5 font-mono text-[13px] leading-relaxed text-[var(--color-ink)] focus:outline-none"
          />
        ) : isPdf && content ? (
          <iframe
            key={`${content.path}-${localVersion}-${revision}`}
            src={api.workspaceFileUrl(content.path, localVersion + revision)}
            title={content.file_name}
            className="h-full w-full border-0 bg-[var(--color-surface-container)]"
          />
        ) : isImage && content ? (
          <div className="flex h-full flex-col items-center justify-center gap-3 bg-[var(--color-surface-container)] p-6">
            <img
              src={api.workspaceFileUrl(content.path, localVersion + revision)}
              alt={content.file_name}
              className="max-h-[60%] max-w-full rounded-lg border border-[var(--color-outline-variant)] object-contain shadow-sm"
            />
            {content.extracted_markdown && (
              <div className="max-h-[35%] w-full overflow-auto rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-3.5 text-[12.5px] whitespace-pre-wrap text-[var(--color-ink-secondary)]">
                {content.extracted_markdown}
              </div>
            )}
          </div>
        ) : isAudio && content ? (
          <div className="flex h-full flex-col items-center justify-center gap-4 p-6">
            <audio
              controls
              src={api.workspaceFileUrl(content.path, localVersion + revision)}
              className="w-full max-w-md"
            />
            {content.extracted_markdown && (
              <div className="w-full overflow-auto rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4 text-[12.5px] whitespace-pre-wrap text-[var(--color-ink-secondary)]">
                {content.extracted_markdown}
              </div>
            )}
          </div>
        ) : isVideo && content ? (
          <div className="flex h-full flex-col items-center gap-4 p-6">
            <video
              controls
              src={api.workspaceFileUrl(content.path, localVersion + revision)}
              className="max-h-[60%] w-full rounded-lg border border-[var(--color-outline-variant)] bg-black"
            />
            {content.extracted_markdown && (
              <div className="w-full flex-1 overflow-auto rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4 text-[12.5px] whitespace-pre-wrap text-[var(--color-ink-secondary)]">
                {content.extracted_markdown}
              </div>
            )}
          </div>
        ) : content?.extracted_markdown || content?.raw_text ? (
          <div className="folio-prose p-6">
            <ReactMarkdown
              remarkPlugins={[remarkGfm, remarkMath]}
              rehypePlugins={[rehypeKatex]}
            >
              {normalizeMathDelimiters(content.extracted_markdown || content.raw_text || "")}
            </ReactMarkdown>
          </div>
        ) : (
          <p className="p-6 text-[13.5px] text-[var(--color-ink-muted)]">
            No preview available for this file yet.
          </p>
        )}
      </div>
    </aside>
  );
}
