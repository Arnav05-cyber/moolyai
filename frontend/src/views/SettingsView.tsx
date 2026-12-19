import { useEffect, useState } from "react";
import { Minus, Plus } from "lucide-react";
import { api } from "../api/client";
import type { SettingsResponse } from "../api/types";
import { ConfirmModal } from "../components/ConfirmModal";
import { pickFolderNative } from "../utils/tauri";

interface SettingsViewProps {
  onSettingsUpdated: (settings: SettingsResponse) => void;
  onIndexCleared: () => void;
}

export function SettingsView({ onSettingsUpdated, onIndexCleared }: SettingsViewProps) {
  const [settings, setSettings] = useState<SettingsResponse | null>(null);
  const [folderInput, setFolderInput] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [clearModalOpen, setClearModalOpen] = useState(false);
  const [clearing, setClearing] = useState(false);

  const loadSettings = async () => {
    try {
      const data = await api.getSettings();
      setSettings(data);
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
    setTimeout(() => setNotice(null), 3000);
  };

  const applyFolder = async (path: string) => {
    setError(null);
    try {
      await api.changeWatchedFolder(path);
      flashNotice("Watched folder updated. Scanning documents in the background.");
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
    // Fallback when running outside Tauri: apply edited text input path.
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
      <div className="mx-auto w-full max-w-[700px]">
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
          {/* Watched folder */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
              Watched folder
            </h2>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
              Supported documents placed in this folder are indexed automatically in the background.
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
          </section>

          {/* Model */}
          <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div>
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">Model</h2>
              <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                Language model used to answer questions.
              </p>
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
                onClick={() => settings && void handleTopKChange(settings.retrieval_top_k - 1)}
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
                onClick={() => settings && void handleTopKChange(settings.retrieval_top_k + 1)}
                className="flex h-9 w-9 items-center justify-center text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
                aria-label="Increase passages"
              >
                <Plus className="h-3.5 w-3.5" />
              </button>
            </div>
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
                  ? `${settings.indexed_count} document${settings.indexed_count === 1 ? "" : "s"} indexed locally`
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
    </div>
  );
}
