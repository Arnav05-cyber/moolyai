import { useEffect, useState } from "react";
import { FlaskConical, Loader2, Minus, Monitor, Moon, Plus, Sun, Undo2 } from "lucide-react";
import { api } from "../api/client";
import type {
  BackupItem,
  EvalSummary,
  FolderPreview,
  SettingsResponse,
} from "../api/types";
import { ConfirmModal } from "../components/ConfirmModal";
import { FolderConsentModal } from "../components/FolderConsentModal";
import type { ThemeMode } from "../store/theme";
import { pickFolderNative } from "../utils/tauri";

interface SettingsViewProps {
  themeMode: ThemeMode;
  onThemeModeChange: (mode: ThemeMode) => void;
  onSettingsUpdated: (settings: SettingsResponse) => void;
  onIndexCleared: () => void;
}

export function SettingsView({
  themeMode,
  onThemeModeChange,
  onSettingsUpdated,
  onIndexCleared,
}: SettingsViewProps) {
  const [settings, setSettings] = useState<SettingsResponse | null>(null);
  const [folderInput, setFolderInput] = useState("");
  const [backups, setBackups] = useState<BackupItem[]>([]);
  const [evalResult, setEvalResult] = useState<EvalSummary | null>(null);
  const [evalRunning, setEvalRunning] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [clearModalOpen, setClearModalOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [consentFolder, setConsentFolder] = useState<string | null>(null);
  const [consentPreview, setConsentPreview] = useState<FolderPreview | null>(null);

  const loadSettings = async () => {
    try {
      const [data, backupList] = await Promise.all([
        api.getSettings(),
        api.listBackups().catch(() => [] as BackupItem[]),
      ]);
      setSettings(data);
      setBackups(backupList);
      setFolderInput(data.watched_folder);
      onSettingsUpdated(data);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to load settings");
    }
  };

  useEffect(() => {
    void loadSettings();
  }, []);

  const flashNotice = (msg: string) => {
    setNotice(msg);
    setTimeout(() => setNotice(null), 4000);
  };

  const applyFolder = async (path: string) => {
    setError(null);
    try {
      const res = await api.changeWatchedFolder(path);
      setFolderInput(res.watched_folder);
      // Backend pauses auto_index and returns a fast preview so user explicitly chooses!
      setConsentFolder(res.watched_folder);
      setConsentPreview(res.preview);
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to change folder");
    }
  };

  const handleChangeFolder = async () => {
    const picked = await pickFolderNative();
    if (picked) {
      setFolderInput(picked);
      await applyFolder(picked);
      return;
    }
    if (folderInput.trim() && folderInput.trim() !== settings?.watched_folder) {
      await applyFolder(folderInput.trim());
    }
  };

  const handleModelChange = async (model: string) => {
    setError(null);
    try {
      const updated = await api.updateSettings({ completion_model: model });
      setSettings(updated);
      onSettingsUpdated(updated);
      flashNotice("Model updated.");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update model");
    }
  };

  const handleAutoIndexToggle = async (next: boolean) => {
    setError(null);
    try {
      const updated = await api.updateSettings({ auto_index: next });
      setSettings(updated);
      onSettingsUpdated(updated);
      flashNotice(
        next
          ? "Auto-indexing enabled for new/modified files."
          : "Auto-indexing paused. Files won't be embedded unless you approve.",
      );
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update auto-indexing");
    }
  };

  const handleTopKChange = async (next: number) => {
    const clamped = Math.max(1, Math.min(15, next));
    if (!settings || clamped === settings.retrieval_top_k) return;
    setError(null);
    try {
      const updated = await api.updateSettings({ retrieval_top_k: clamped });
      setSettings(updated);
      onSettingsUpdated(updated);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update retrieval count");
    }
  };

  const handleUndoLast = async () => {
    setUndoing(true);
    setError(null);
    try {
      const res = await api.undoLastAction();
      flashNotice(
        res.status === "undone"
          ? `Reverted: ${res.summary ?? res.operation_id}`
          : "No backup operations to undo.",
      );
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Undo failed");
    } finally {
      setUndoing(false);
    }
  };

  const handleRunEval = async () => {
    setEvalRunning(true);
    setError(null);
    try {
      const res = await api.runEval({ top_k: settings?.retrieval_top_k });
      setEvalResult(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Evaluation benchmark failed");
    } finally {
      setEvalRunning(false);
    }
  };

  const handleConfirmClearIndex = async () => {
    setClearing(true);
    setError(null);
    try {
      await api.clearIndex();
      setClearModalOpen(false);
      onIndexCleared();
      await loadSettings();
      flashNotice("Local search index cleared. Files on disk were untouched.");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to clear index");
    } finally {
      setClearing(false);
    }
  };

  return (
    <div className="h-full overflow-y-auto bg-[var(--color-surface)] px-10 py-9">
      <div className="mx-auto w-full max-w-[740px] pb-10">
        <h1 className="text-[24px] font-semibold tracking-tight text-[var(--color-ink)]">
          Settings
        </h1>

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

        <div className="mt-6 space-y-5">
          {/* Appearance */}
          <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div>
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                Appearance
              </h2>
              <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                Choose Light, Dark, or follow your operating system setting.
              </p>
            </div>
            <div className="inline-flex rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] p-1">
              {(
                [
                  { id: "light", label: "Light", icon: Sun },
                  { id: "dark", label: "Dark", icon: Moon },
                  { id: "system", label: "System", icon: Monitor },
                ] as const
              ).map(({ id, label, icon: Icon }) => {
                const active = themeMode === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => onThemeModeChange(id)}
                    className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[13px] font-medium transition-colors ${
                      active
                        ? "bg-[var(--color-surface-bright)] text-[var(--color-ink)] shadow-sm"
                        : "text-[var(--color-ink-muted)] hover:text-[var(--color-ink)]"
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5" />
                    {label}
                  </button>
                );
              })}
            </div>
          </section>

          {/* Watched folder */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
              Watched folder
            </h2>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
              Switching folders always asks before indexing or embedding any files (safe for large folders like Downloads).
            </p>
            <div className="mt-4 flex items-center gap-2.5">
              <input
                type="text"
                value={folderInput}
                onChange={(e) => setFolderInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && folderInput.trim()) {
                    void applyFolder(folderInput.trim());
                  }
                }}
                className="flex-1 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-3.5 py-2 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
              />
              <button
                type="button"
                onClick={() => void handleChangeFolder()}
                className="shrink-0 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-4 py-2 text-[13.5px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)]"
              >
                Change folder
              </button>
            </div>

            <div className="mt-4 flex items-center justify-between border-t border-[var(--color-outline-variant)] pt-4">
              <div>
                <div className="text-[13.5px] font-medium text-[var(--color-ink)]">
                  Auto-index new &amp; modified files
                </div>
                <div className="text-[12.5px] text-[var(--color-ink-muted)]">
                  Disable to keep this folder browse/edit-only unless you explicitly choose files.
                </div>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={settings?.auto_index ?? false}
                disabled={!settings}
                onClick={() =>
                  settings && void handleAutoIndexToggle(!settings.auto_index)
                }
                className={`relative h-6 w-11 shrink-0 rounded-full transition-colors ${
                  settings?.auto_index ? "bg-[var(--color-primary-btn)]" : "bg-[var(--color-outline)]/40"
                }`}
              >
                <span
                  className={`absolute top-0.5 left-0.5 h-5 w-5 rounded-full bg-white shadow transition-transform ${
                    settings?.auto_index ? "translate-x-5" : "translate-x-0"
                  }`}
                />
              </button>
            </div>
          </section>

          {/* Model */}
          <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div>
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">Model</h2>
              <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                Language model used to answer questions and run workspace actions.
              </p>
              {settings && (
                <p className="mt-1.5 font-mono text-[11.5px] text-[var(--color-secondary)]">
                  Embeddings: {settings.embedding_model} · Parser v{settings.parser_version}
                </p>
              )}
            </div>
            <select
              value={settings?.completion_model ?? ""}
              disabled={!settings}
              onChange={(e) => void handleModelChange(e.target.value)}
              className="min-w-[220px] rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13.5px] font-medium text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
            >
              {(settings?.available_models ?? []).map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label}
                </option>
              ))}
            </select>
          </section>

          {/* Retrieval stepper */}
          <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div>
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                Retrieval
              </h2>
              <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                Number of source passages included with each document-backed answer.
              </p>
            </div>
            <div className="inline-flex items-center overflow-hidden rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)]">
              <button
                type="button"
                disabled={!settings || settings.retrieval_top_k <= 1}
                onClick={() =>
                  settings && void handleTopKChange(settings.retrieval_top_k - 1)
                }
                className="flex h-9 w-9 items-center justify-center text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
                aria-label="Decrease passages"
              >
                <Minus className="h-3.5 w-3.5" />
              </button>
              <span className="flex h-9 w-11 items-center justify-center border-x border-[var(--color-outline-variant)] font-mono text-[13.5px] font-medium text-[var(--color-ink)]">
                {settings?.retrieval_top_k ?? "—"}
              </span>
              <button
                type="button"
                disabled={!settings || settings.retrieval_top_k >= 15}
                onClick={() =>
                  settings && void handleTopKChange(settings.retrieval_top_k + 1)
                }
                className="flex h-9 w-9 items-center justify-center text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
                aria-label="Increase passages"
              >
                <Plus className="h-3.5 w-3.5" />
              </button>
            </div>
          </section>

          {/* Backups & Undo History */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center justify-between gap-3">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Action backups &amp; Undo
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Every file edit or PDF mutation saves a snapshot in <span className="font-mono">.assistant_backups</span>.
                </p>
              </div>
              <button
                type="button"
                disabled={backups.length === 0 || undoing}
                onClick={() => void handleUndoLast()}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
              >
                <Undo2 className="h-3.5 w-3.5" />
                {undoing ? "Undoing…" : "Undo last"}
              </button>
            </div>

            {backups.length > 0 && (
              <div className="mt-4 divide-y divide-[var(--color-outline-variant)] rounded-lg border border-[var(--color-outline-variant)]">
                {backups.slice(0, 6).map((b) => (
                  <div
                    key={b.operation_id}
                    className="flex items-center justify-between gap-3 px-3.5 py-2.5 text-[12.5px]"
                  >
                    <div className="min-w-0">
                      <span className="font-medium text-[var(--color-ink)]">
                        {b.summary}
                      </span>
                      <span className="ml-2 rounded bg-[var(--color-surface-container)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--color-secondary)]">
                        {b.tool}
                      </span>
                    </div>
                    <span className="shrink-0 font-mono text-[11px] text-[var(--color-ink-muted)]">
                      {b.operation_id}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* RAG Evaluation Harness */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center justify-between gap-3">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Retrieval evaluation
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Runs <span className="font-mono">eval/sample_dataset.json</span> to measure Hit@K, Recall@K, MRR, and nDCG@K.
                </p>
              </div>
              <button
                type="button"
                disabled={evalRunning}
                onClick={() => void handleRunEval()}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
              >
                {evalRunning ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <FlaskConical className="h-3.5 w-3.5 text-[var(--color-primary)]" />
                )}
                {evalRunning ? "Running…" : "Run benchmark"}
              </button>
            </div>

            {evalResult && (
              <div className="mt-4 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
                <div className="grid grid-cols-4 gap-3 font-mono text-[12.5px]">
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">
                      Hit@{evalResult.k}
                    </div>
                    <div className="text-[15px] font-semibold text-[var(--color-primary)]">
                      {(evalResult.hit_rate * 100).toFixed(0)}%
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">
                      Recall@{evalResult.k}
                    </div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {evalResult.mean_recall.toFixed(2)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">MRR</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {evalResult.mrr.toFixed(2)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">
                      nDCG@{evalResult.k}
                    </div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {evalResult.mean_ndcg.toFixed(2)}
                    </div>
                  </div>
                </div>
              </div>
            )}
          </section>

          {/* Data & Clear index */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">Data</h2>
            <p className="mt-1.5 text-[13.5px] leading-relaxed text-[var(--color-ink-muted)]">
              Your documents stay on this machine and are indexed locally in PostgreSQL. When you ask a question that matches your documents, the relevant text passages are sent to the selected Gemini model to generate an answer.
            </p>
            <div className="mt-5 flex items-center justify-between border-t border-[var(--color-outline-variant)] pt-4">
              <span className="text-[13.5px] text-[var(--color-ink-muted)]">
                {settings
                  ? `${settings.indexed_count} indexed · ${settings.processing_count} processing · ${settings.failed_count} failed`
                  : "Loading…"}
              </span>
              <button
                type="button"
                disabled={!settings}
                onClick={() => setClearModalOpen(true)}
                className="rounded-lg border border-[#f2c8c8] bg-[var(--color-error-container)] px-3.5 py-2 text-[13px] font-medium text-[var(--color-error)] transition-colors hover:bg-[#f9dede] disabled:opacity-50"
              >
                Clear index
              </button>
            </div>
          </section>
        </div>
      </div>

      <ConfirmModal
        open={clearModalOpen}
        title="Clear local search index?"
        description="This removes all indexed documents, chunks, and cached embeddings from PostgreSQL. Your original files inside the watched folder will not be deleted."
        confirmLabel="Clear index"
        destructive
        busy={clearing}
        onCancel={() => setClearModalOpen(false)}
        onConfirm={() => void handleConfirmClearIndex()}
      />

      <FolderConsentModal
        open={consentPreview !== null && consentFolder !== null}
        folder={consentFolder ?? ""}
        preview={consentPreview}
        onClose={() => {
          setConsentPreview(null);
          setConsentFolder(null);
        }}
        onDone={(msg) => {
          setConsentPreview(null);
          setConsentFolder(null);
          flashNotice(msg);
          void loadSettings();
        }}
      />
    </div>
  );
}
