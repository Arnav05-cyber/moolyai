import { useEffect, useState } from "react";
import {
  Clock,
  Database,
  FileText,
  FlaskConical,
  Loader2,
  Minus,
  Monitor,
  Moon,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Sun,
  Trash2,
  Undo2,
  Wrench,
} from "lucide-react";
import { api } from "../api/client";
import type {
  ActionTemplate,
  BackupItem,
  BatchPatchEdit,
  CacheStats,
  EvalDataset,
  EvalRun,
  EvalSummary,
  FolderPreview,
  ReportSchedule,
  SettingsResponse,
  UsageEvent,
  UsageSummary,
  WorkspaceStatus,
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

function ToggleSwitch({
  checked,
  disabled,
  onChange,
  label,
}: {
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative h-6 w-11 shrink-0 rounded-full transition-colors disabled:opacity-40 ${
        checked ? "bg-[var(--color-primary-btn)]" : "bg-[var(--color-outline)]/40"
      }`}
    >
      <span
        className={`absolute top-0.5 left-0.5 h-5 w-5 rounded-full bg-white shadow transition-transform ${
          checked ? "translate-x-5" : "translate-x-0"
        }`}
      />
    </button>
  );
}

function formatTime(iso: string | null): string {
  if (!iso) return "-";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString();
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
  const [evalDatasets, setEvalDatasets] = useState<EvalDataset[]>([]);
  const [evalDataset, setEvalDataset] = useState("eval/sample_dataset.json");
  const [evalHistory, setEvalHistory] = useState<EvalRun[]>([]);
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  const [usageEvents, setUsageEvents] = useState<UsageEvent[]>([]);
  const [dailyBudgetInput, setDailyBudgetInput] = useState("0");
  const [monthlyBudgetInput, setMonthlyBudgetInput] = useState("0");
  const [warnRatioInput, setWarnRatioInput] = useState("0.8");
  const [enforcementInput, setEnforcementInput] = useState("warn");
  const [savingBudget, setSavingBudget] = useState(false);
  const [resettingUsage, setResettingUsage] = useState(false);
  const [resetUsageModalOpen, setResetUsageModalOpen] = useState(false);
  const [workspaceStatus, setWorkspaceStatus] = useState<WorkspaceStatus | null>(null);
  const [templates, setTemplates] = useState<ActionTemplate[]>([]);
  const [templateId, setTemplateId] = useState("meeting_notes");
  const [templatePath, setTemplatePath] = useState("");
  const [templateTitle, setTemplateTitle] = useState("");
  const [templateContext, setTemplateContext] = useState("");
  const [applyingTemplate, setApplyingTemplate] = useState(false);
  const [batchEdits, setBatchEdits] = useState<BatchPatchEdit[]>([
    { path: "", find: "", replace: "", replace_all: false },
  ]);
  const [batchBusy, setBatchBusy] = useState(false);
  const [schedules, setSchedules] = useState<ReportSchedule[]>([]);
  const [schedName, setSchedName] = useState("");
  const [schedPrompt, setSchedPrompt] = useState("");
  const [schedPath, setSchedPath] = useState("reports/weekly.md");
  const [schedMinutes, setSchedMinutes] = useState(1440);
  const [schedBusy, setSchedBusy] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const [undoingSession, setUndoingSession] = useState<string | null>(null);
  const [cleaningWorkspace, setCleaningWorkspace] = useState(false);
  const [clearingCache, setClearingCache] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [clearModalOpen, setClearModalOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [consentFolder, setConsentFolder] = useState<string | null>(null);
  const [consentPreview, setConsentPreview] = useState<FolderPreview | null>(null);

  const loadSettings = async () => {
    try {
      const [
        data,
        backupList,
        cache,
        usageSummary,
        events,
        ws,
        datasets,
        history,
        templateList,
        scheduleList,
      ] = await Promise.all([
        api.getSettings(),
        api.listBackups().catch(() => [] as BackupItem[]),
        api.getCacheStats().catch(() => null),
        api.getUsageSummary().catch(() => null),
        api.listUsageEvents(20).catch(() => [] as UsageEvent[]),
        api.getWorkspaceStatus().catch(() => null),
        api.listEvalDatasets().catch(() => [] as EvalDataset[]),
        api.listEvalHistory().catch(() => [] as EvalRun[]),
        api.listActionTemplates().catch(() => [] as ActionTemplate[]),
        api.listSchedules().catch(() => [] as ReportSchedule[]),
      ]);
      setSettings(data);
      setBackups(backupList);
      setCacheStats(cache);
      setUsage(usageSummary);
      setUsageEvents(events);
      setDailyBudgetInput(String(data.daily_token_budget));
      setMonthlyBudgetInput(String(data.monthly_cost_budget_usd));
      setWarnRatioInput(String(data.budget_warn_ratio));
      setEnforcementInput(data.budget_enforcement);
      setWorkspaceStatus(ws);
      setEvalDatasets(datasets);
      setEvalHistory(history);
      setTemplates(templateList);
      if (templateList.length > 0) {
        setTemplateId((prev) =>
          templateList.some((t) => t.id === prev) ? prev : templateList[0].id,
        );
      }
      setSchedules(scheduleList);
      if (datasets.length > 0) {
        setEvalDataset((prev) =>
          datasets.some((d) => d.path === prev) ? prev : datasets[0].path,
        );
      }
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
      setConsentFolder(res.watched_folder);
      setConsentPreview(res.preview);
      if (res.purged_stale > 0) {
        flashNotice(
          `Isolated workspace: removed ${res.purged_stale} document(s) from previous folder.`,
        );
      }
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

  const patchSettings = async (patch: Record<string, unknown>, message: string) => {
    setError(null);
    try {
      const updated = await api.updateSettings(
        patch as Parameters<typeof api.updateSettings>[0],
      );
      setSettings(updated);
      onSettingsUpdated(updated);
      flashNotice(message);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update settings");
    }
  };

  const handleModelChange = (model: string) =>
    patchSettings({ completion_model: model }, "Model updated.");

  const handleAutoIndexToggle = (next: boolean) =>
    patchSettings(
      { auto_index: next },
      next
        ? "Auto-indexing enabled for new/modified files."
        : "Auto-indexing paused. Files won't be embedded unless you approve.",
    );

  const handleTopKChange = (next: number) => {
    const clamped = Math.max(1, Math.min(15, next));
    if (!settings || clamped === settings.retrieval_top_k) return;
    void patchSettings({ retrieval_top_k: clamped }, "Retrieval count updated.");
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

  const handleUndoSession = async (sessionId: string) => {
    setUndoingSession(sessionId);
    setError(null);
    try {
      const res = await api.undoSessionActions(sessionId);
      flashNotice(
        res.status === "undone"
          ? `Reverted ${res.undone_count} operation(s) from this session: ${res.summaries.join("; ")}`
          : "No operations recorded for this session.",
      );
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Session undo failed");
    } finally {
      setUndoingSession(null);
    }
  };

  const handleRunEval = async () => {
    setEvalRunning(true);
    setError(null);
    try {
      const res = await api.runEval({
        dataset_path: evalDataset,
        top_k: settings?.retrieval_top_k,
      });
      setEvalResult(res);
      const history = await api.listEvalHistory().catch(() => [] as EvalRun[]);
      setEvalHistory(history);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Evaluation benchmark failed");
    } finally {
      setEvalRunning(false);
    }
  };

  const handleClearCache = async () => {
    setClearingCache(true);
    setError(null);
    try {
      const stats = await api.clearCache();
      setCacheStats(stats);
      flashNotice("Caches cleared. Usage history was preserved.");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to clear caches");
    } finally {
      setClearingCache(false);
    }
  };


  const handleSaveBudget = async () => {
    const daily = Number(dailyBudgetInput);
    const monthly = Number(monthlyBudgetInput);
    const ratio = Number(warnRatioInput);
    if (!Number.isFinite(daily) || daily < 0 || !Number.isFinite(monthly) || monthly < 0 || !Number.isFinite(ratio)) {
      setError("Enter valid non-negative budget numbers.");
      return;
    }
    setSavingBudget(true);
    setError(null);
    try {
      const updated = await api.updateSettings({
        daily_token_budget: Math.floor(daily),
        monthly_cost_budget_usd: monthly,
        budget_warn_ratio: Math.min(1, Math.max(0.1, ratio)),
        budget_enforcement: enforcementInput,
      });
      setSettings(updated);
      onSettingsUpdated(updated);
      setDailyBudgetInput(String(updated.daily_token_budget));
      setMonthlyBudgetInput(String(updated.monthly_cost_budget_usd));
      setWarnRatioInput(String(updated.budget_warn_ratio));
      setEnforcementInput(updated.budget_enforcement);
      const [summary, events] = await Promise.all([
        api.getUsageSummary().catch(() => null),
        api.listUsageEvents(20).catch(() => [] as UsageEvent[]),
      ]);
      setUsage(summary);
      setUsageEvents(events);
      flashNotice("Usage budgets updated.");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update budgets");
    } finally {
      setSavingBudget(false);
    }
  };

  const handleResetUsage = async () => {
    setResettingUsage(true);
    setError(null);
    try {
      await api.resetUsage();
      setResetUsageModalOpen(false);
      const [summary, events, stats] = await Promise.all([
        api.getUsageSummary().catch(() => null),
        api.listUsageEvents(20).catch(() => [] as UsageEvent[]),
        api.getCacheStats().catch(() => null),
      ]);
      setUsage(summary);
      setUsageEvents(events);
      setCacheStats(stats);
      flashNotice("Usage history and spend counters reset.");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to reset usage history");
    } finally {
      setResettingUsage(false);
    }
  };

  const handleCleanupWorkspace = async () => {
    setCleaningWorkspace(true);
    setError(null);
    try {
      const res = await api.cleanupWorkspace();
      flashNotice(res.message);
      const ws = await api.getWorkspaceStatus().catch(() => null);
      setWorkspaceStatus(ws);
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Workspace cleanup failed");
    } finally {
      setCleaningWorkspace(false);
    }
  };

  const handleApplyTemplate = async () => {
    if (!templateTitle.trim() || !templatePath.trim()) {
      setError("Provide a title and destination path for the template.");
      return;
    }
    setApplyingTemplate(true);
    setError(null);
    try {
      const res = await api.applyActionTemplate({
        template_id: templateId,
        path: templatePath.trim(),
        title: templateTitle.trim(),
        context: templateContext.trim() || undefined,
      });
      flashNotice(res.message);
      setTemplatePath("");
      setTemplateTitle("");
      setTemplateContext("");
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to create document from template");
    } finally {
      setApplyingTemplate(false);
    }
  };

  const handleApplyBatch = async () => {
    const edits = batchEdits.filter(
      (e) => e.path.trim() && e.find.length > 0,
    );
    if (edits.length === 0) {
      setError("Add at least one batch edit with path and search text.");
      return;
    }
    setBatchBusy(true);
    setError(null);
    try {
      const res = await api.applyBatchPatch(edits);
      flashNotice(res.message);
      setBatchEdits([{ path: "", find: "", replace: "", replace_all: false }]);
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Batch edit failed");
    } finally {
      setBatchBusy(false);
    }
  };

  const handleCreateSchedule = async () => {
    if (!schedName.trim() || !schedPrompt.trim() || !schedPath.trim()) {
      setError("Schedule name, prompt, and output path are required.");
      return;
    }
    setSchedBusy(true);
    setError(null);
    try {
      await api.createSchedule({
        name: schedName.trim(),
        prompt: schedPrompt.trim(),
        interval_minutes: schedMinutes,
        output_path: schedPath.trim(),
        enabled: true,
      });
      setSchedName("");
      setSchedPrompt("");
      flashNotice("Scheduled report created.");
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to create schedule");
    } finally {
      setSchedBusy(false);
    }
  };

  const handleToggleSchedule = async (schedule: ReportSchedule) => {
    setError(null);
    try {
      await api.updateSchedule(schedule.id, !schedule.enabled);
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to update schedule");
    }
  };

  const handleRunSchedule = async (id: string) => {
    setSchedBusy(true);
    setError(null);
    try {
      const res = await api.runScheduleNow(id);
      flashNotice(res.message);
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Scheduled report run failed");
    } finally {
      setSchedBusy(false);
    }
  };

  const handleDeleteSchedule = async (id: string) => {
    setError(null);
    try {
      await api.deleteSchedule(id);
      flashNotice("Schedule deleted.");
      await loadSettings();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to delete schedule");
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

  const groupedSessions = Array.from(
    new Set(
      backups
        .map((b) => b.session_id)
        .filter((s): s is string => Boolean(s)),
    ),
  );

  return (
    <div className="h-full overflow-y-auto bg-[var(--color-surface)] px-10 py-9">
      <div className="mx-auto w-full max-w-[820px] pb-10">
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

          {/* Watched folder + workspace isolation */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-start justify-between gap-4">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Watched folder &amp; workspace
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Switching folders isolates retrieval to the new workspace and removes documents indexed from other folders. Indexing always asks first.
                </p>
              </div>
              {workspaceStatus && (
                <div className="shrink-0 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-3 py-2 text-right font-mono text-[11.5px] text-[var(--color-ink-muted)]">
                  <div>
                    <span className="text-[var(--color-ink)]">
                      {workspaceStatus.indexed_in_workspace}
                    </span>{" "}
                    in workspace
                  </div>
                  <div
                    className={
                      workspaceStatus.stale_outside_workspace > 0
                        ? "text-[var(--color-error)]"
                        : ""
                    }
                  >
                    {workspaceStatus.stale_outside_workspace} stale outside
                  </div>
                </div>
              )}
            </div>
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
              <ToggleSwitch
                label="Auto-index files"
                checked={settings?.auto_index ?? false}
                disabled={!settings}
                onChange={(next) => void handleAutoIndexToggle(next)}
              />
            </div>

            {workspaceStatus && workspaceStatus.stale_outside_workspace > 0 && (
              <div className="mt-4 flex items-center justify-between gap-3 rounded-lg border border-[#f0d8c0] bg-[#fff7ee] px-3.5 py-2.5">
                <span className="text-[12.5px] text-[#7a4a18]">
                  {workspaceStatus.stale_outside_workspace} indexed document(s) are outside the active workspace and can still appear in retrieval.
                </span>
                <button
                  type="button"
                  disabled={cleaningWorkspace}
                  onClick={() => void handleCleanupWorkspace()}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                >
                  {cleaningWorkspace ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <RefreshCw className="h-3.5 w-3.5" />
                  )}
                  Clean stale documents
                </button>
              </div>
            )}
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
                  Embeddings: {settings.embedding_model} | Parser v{settings.parser_version}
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

          {/* Retrieval & quality tuning */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
              Retrieval quality &amp; tuning
            </h2>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
              Control how many passages are retrieved and how hybrid ranking, query expansion, and reranking work.
            </p>

            <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-[var(--color-outline-variant)] pt-4">
              <div className="text-[13.5px] text-[var(--color-ink)]">
                Passages per answer (top K)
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
                  {settings?.retrieval_top_k ?? "-"}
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
            </div>

            <div className="mt-4 flex items-center justify-between gap-3">
              <div>
                <div className="text-[13.5px] text-[var(--color-ink)]">
                  Query expansion
                </div>
                <div className="text-[12.5px] text-[var(--color-ink-muted)]">
                  Fuse a keyword-only query variant with RRF to improve recall.
                </div>
              </div>
              <ToggleSwitch
                label="Query expansion"
                checked={settings?.query_expansion_enabled ?? true}
                disabled={!settings}
                onChange={(next) =>
                  void patchSettings(
                    { query_expansion_enabled: next },
                    `Query expansion ${next ? "enabled" : "disabled"}.`,
                  )
                }
              />
            </div>

            <div className="mt-4 flex items-center justify-between gap-3">
              <div>
                <div className="text-[13.5px] text-[var(--color-ink)]">
                  Lexical reranking
                </div>
                <div className="text-[12.5px] text-[var(--color-ink-muted)]">
                  Boost chunks that lexically overlap the question terms.
                </div>
              </div>
              <ToggleSwitch
                label="Lexical reranking"
                checked={settings?.rerank_enabled ?? true}
                disabled={!settings}
                onChange={(next) =>
                  void patchSettings(
                    { rerank_enabled: next },
                    `Reranking ${next ? "enabled" : "disabled"}.`,
                  )
                }
              />
            </div>

            {settings && (
              <div className="mt-4 grid grid-cols-2 gap-4 border-t border-[var(--color-outline-variant)] pt-4">
                <label className="flex flex-col gap-1.5 text-[12.5px] text-[var(--color-ink-muted)]">
                  RRF constant (k)
                  <input
                    key={`rrf-${settings.rrf_k}`}
                    type="number"
                    min={1}
                    max={1000}
                    step={1}
                    defaultValue={settings.rrf_k}
                    onBlur={(e) => {
                      const value = Number(e.target.value);
                      if (Number.isFinite(value) && value !== settings.rrf_k) {
                        void patchSettings(
                          { rrf_k: value },
                          "RRF constant updated.",
                        );
                      }
                    }}
                    className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-3 py-1.5 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                  />
                </label>
                <label className="flex flex-col gap-1.5 text-[12.5px] text-[var(--color-ink-muted)]">
                  Max chunks per document
                  <select
                    value={settings.max_chunks_per_doc}
                    onChange={(e) =>
                      void patchSettings(
                        { max_chunks_per_doc: Number(e.target.value) },
                        "Per-document chunk cap updated.",
                      )
                    }
                    className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-3 py-1.5 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                  >
                    {[1, 2, 3, 4, 5].map((n) => (
                      <option key={n} value={n}>
                        {n}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
            )}
          </section>

          {/* Response cache & cost controls */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-start justify-between gap-4">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Response cache &amp; cost controls
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Cache side-effect-free answers in memory with a persistent PostgreSQL mirror that survives restarts. Mutating requests always bypass the cache.
                </p>
              </div>
              <ToggleSwitch
                label="Response cache"
                checked={settings?.response_cache_enabled ?? true}
                disabled={!settings}
                onChange={(next) =>
                  void patchSettings(
                    { response_cache_enabled: next },
                    `Response cache ${next ? "enabled" : "disabled"}.`,
                  )
                }
              />
            </div>

            {cacheStats && (
              <>
                <div className="mt-4 grid grid-cols-4 gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4 font-mono text-[12px]">
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">Hit rate</div>
                    <div className="text-[15px] font-semibold text-[var(--color-primary)]">
                      {(cacheStats.response_hit_rate * 100).toFixed(0)}%
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {cacheStats.response_hits} hit / {cacheStats.response_misses} miss
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">Cached responses</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {cacheStats.response_entries}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {cacheStats.persisted_response_entries} persisted ({cacheStats.cache_backend})
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">Tokens used</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {cacheStats.total_input_tokens + cacheStats.total_output_tokens}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {cacheStats.total_input_tokens} in / {cacheStats.total_output_tokens} out
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">
                      Tokens saved
                    </div>
                    <div className="text-[15px] font-semibold text-[var(--color-primary)]">
                      {cacheStats.saved_input_tokens + cacheStats.saved_output_tokens}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      corpus v{cacheStats.corpus_version} | {cacheStats.retrieval_entries} retrieval / {cacheStats.query_entries} query
                    </div>
                  </div>
                </div>
                <div className="mt-3 flex justify-end">
                  <button
                    type="button"
                    disabled={clearingCache}
                    onClick={() => void handleClearCache()}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                  >
                    {clearingCache ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Trash2 className="h-3.5 w-3.5" />
                    )}
                    Clear response caches
                  </button>
                </div>
              </>
            )}

            {usage && (
              <div className="mt-5 border-t border-[var(--color-outline-variant)] pt-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 className="text-[13.5px] font-semibold text-[var(--color-ink)]">
                      Usage &amp; budgets
                    </h3>
                    <p className="mt-0.5 text-[12px] text-[var(--color-ink-muted)]">
                      Tracked in PostgreSQL across restarts. Cache hits add zero spend.
                    </p>
                  </div>
                  <span className={`rounded px-2 py-0.5 font-mono text-[10.5px] ${
                    usage.budget_state === "blocked"
                      ? "bg-[var(--color-error-container)] text-[var(--color-error)]"
                      : usage.budget_state === "warning"
                        ? "bg-[#fff3e0] text-[#8a5a12]"
                        : "bg-[var(--color-secondary-container)] text-[var(--color-primary)]"
                  }`}>
                    {usage.budget_state}
                  </span>
                </div>

                {usage.budget_message && (
                  <div className={`mt-3 rounded-lg border px-3.5 py-2.5 text-[12.5px] ${
                    usage.budget_blocked
                      ? "border-[#f2c8c8] bg-[var(--color-error-container)] text-[var(--color-error)]"
                      : "border-[#f0d8c0] bg-[#fff7ee] text-[#7a4a18]"
                  }`}>
                    {usage.budget_message}
                  </div>
                )}

                <div className="mt-3 grid grid-cols-4 gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4 font-mono text-[12px]">
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">Today tokens</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {usage.today_total_tokens}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {usage.today_input_tokens} in / {usage.today_output_tokens} out | {usage.today_requests} calls
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">This month est.</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      ${usage.month_cost_usd.toFixed(4)}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {usage.month_requests} calls
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">Cache savings</div>
                    <div className="text-[15px] font-semibold text-[var(--color-primary)]">
                      {usage.cached_input_tokens_saved + usage.cached_output_tokens_saved}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      {usage.cached_requests} cached hits
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--color-ink-muted)]">All-time requests</div>
                    <div className="text-[15px] font-semibold text-[var(--color-ink)]">
                      {usage.total_requests}
                    </div>
                    <div className="text-[10.5px] text-[var(--color-ink-muted)]">
                      backend: {usage.cache_backend}
                    </div>
                  </div>
                </div>

                {usage.daily_token_budget > 0 && (
                  <div className="mt-3">
                    <div className="flex justify-between text-[11.5px] text-[var(--color-ink-muted)]">
                      <span>Daily token budget</span>
                      <span className="font-mono">
                        {usage.today_total_tokens} / {usage.daily_token_budget}
                      </span>
                    </div>
                    <div className="mt-1 h-2 overflow-hidden rounded-full bg-[var(--color-surface-container)]">
                      <div
                        className={`h-full rounded-full ${
                          usage.budget_blocked ? "bg-[var(--color-error)]" : "bg-[var(--color-primary)]"
                        }`}
                        style={{ width: `${Math.min(100, (usage.today_total_tokens / usage.daily_token_budget) * 100)}%` }}
                      />
                    </div>
                  </div>
                )}

                {usage.monthly_cost_budget_usd > 0 && (
                  <div className="mt-3">
                    <div className="flex justify-between text-[11.5px] text-[var(--color-ink-muted)]">
                      <span>Monthly cost budget</span>
                      <span className="font-mono">
                        ${usage.month_cost_usd.toFixed(4)} / ${usage.monthly_cost_budget_usd.toFixed(2)}
                      </span>
                    </div>
                    <div className="mt-1 h-2 overflow-hidden rounded-full bg-[var(--color-surface-container)]">
                      <div
                        className={`h-full rounded-full ${
                          usage.budget_blocked ? "bg-[var(--color-error)]" : "bg-[var(--color-primary)]"
                        }`}
                        style={{ width: `${Math.min(100, (usage.month_cost_usd / usage.monthly_cost_budget_usd) * 100)}%` }}
                      />
                    </div>
                  </div>
                )}

                <div className="mt-4 grid grid-cols-2 gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
                  <label className="flex flex-col gap-1 text-[11.5px] text-[var(--color-ink-muted)]">
                    Daily token budget (0 = unlimited)
                    <input
                      type="number"
                      min={0}
                      step={1000}
                      value={dailyBudgetInput}
                      onChange={(e) => setDailyBudgetInput(e.target.value)}
                      className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                  </label>
                  <label className="flex flex-col gap-1 text-[11.5px] text-[var(--color-ink-muted)]">
                    Monthly cost budget in USD (0 = unlimited)
                    <input
                      type="number"
                      min={0}
                      step={0.5}
                      value={monthlyBudgetInput}
                      onChange={(e) => setMonthlyBudgetInput(e.target.value)}
                      className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                  </label>
                  <label className="flex flex-col gap-1 text-[11.5px] text-[var(--color-ink-muted)]">
                    Warn at fraction of budget (0.1 - 1.0)
                    <input
                      type="number"
                      min={0.1}
                      max={1}
                      step={0.05}
                      value={warnRatioInput}
                      onChange={(e) => setWarnRatioInput(e.target.value)}
                      className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 font-mono text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                  </label>
                  <label className="flex flex-col gap-1 text-[11.5px] text-[var(--color-ink-muted)]">
                    When budget is reached
                    <select
                      value={enforcementInput}
                      onChange={(e) => setEnforcementInput(e.target.value)}
                      className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    >
                      <option value="warn">Warn and continue</option>
                      <option value="block">Block new model calls</option>
                    </select>
                  </label>
                  <div className="col-span-2 flex justify-end">
                    <button
                      type="button"
                      disabled={savingBudget}
                      onClick={() => void handleSaveBudget()}
                      className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 py-1.5 text-[12.5px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
                    >
                      {savingBudget && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                      Save budgets
                    </button>
                  </div>
                </div>

                {usageEvents.length > 0 && (
                  <div className="mt-4">
                    <div className="mb-2 flex items-center justify-between">
                      <span className="text-[12px] font-medium text-[var(--color-ink-muted)]">
                        Recent usage
                      </span>
                      <button
                        type="button"
                        onClick={() => setResetUsageModalOpen(true)}
                        className="inline-flex items-center gap-1 rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-ink-muted)] hover:text-[var(--color-error)]"
                      >
                        Reset usage history
                      </button>
                    </div>
                    <div className="divide-y divide-[var(--color-outline-variant)] rounded-lg border border-[var(--color-outline-variant)]">
                      {usageEvents.slice(0, 8).map((ev) => (
                        <div
                          key={ev.id}
                          className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 font-mono text-[11px]"
                        >
                          <span className="flex items-center gap-2 text-[var(--color-ink)]">
                            {ev.cached && (
                              <span className="rounded bg-[var(--color-secondary-container)] px-1.5 py-0.5 text-[10px] text-[var(--color-primary)]">
                                cached
                              </span>
                            )}
                            <span>{ev.mode}</span>
                            <span className="text-[var(--color-ink-muted)]">{ev.model}</span>
                          </span>
                          <span className="text-[var(--color-ink-muted)]">
                            {ev.input_tokens} in / {ev.output_tokens} out | ${ev.estimated_cost_usd.toFixed(5)}
                          </span>
                          <span className="text-[var(--color-ink-muted)]">
                            {formatTime(ev.created_at)}
                          </span>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            )}
          </section>

          {/* Smarter actions: templates + batch edits */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center gap-2">
              <Wrench className="h-4 w-4 text-[var(--color-primary)]" />
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                Templates &amp; batch edits
              </h2>
            </div>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
              Create structured documents from templates or apply multiple find-and-replace edits in a single undoable backup operation. Chat actions also show diffs before applying.
            </p>

            <div className="mt-4 grid gap-3 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
              <div className="grid grid-cols-2 gap-3">
                <select
                  value={templateId}
                  onChange={(e) => setTemplateId(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                >
                  {templates.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                </select>
                <input
                  type="text"
                  placeholder="Destination path (e.g. notes/kickoff.md)"
                  value={templatePath}
                  onChange={(e) => setTemplatePath(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 font-mono text-[12.5px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                />
              </div>
              {templates.find((t) => t.id === templateId) && (
                <p className="text-[12px] text-[var(--color-ink-muted)]">
                  {templates.find((t) => t.id === templateId)!.description}
                </p>
              )}
              <div className="grid grid-cols-2 gap-3">
                <input
                  type="text"
                  placeholder="Document title"
                  value={templateTitle}
                  onChange={(e) => setTemplateTitle(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                />
                <input
                  type="text"
                  placeholder="Initial context / notes (optional)"
                  value={templateContext}
                  onChange={(e) => setTemplateContext(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                />
              </div>
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={applyingTemplate}
                  onClick={() => void handleApplyTemplate()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 py-1.5 text-[12.5px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
                >
                  {applyingTemplate ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <FileText className="h-3.5 w-3.5" />
                  )}
                  Create from template
                </button>
              </div>
            </div>

            <div className="mt-4 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
              <div className="mb-2 flex items-center justify-between">
                <span className="text-[13px] font-medium text-[var(--color-ink)]">
                  Batch find &amp; replace
                </span>
                <button
                  type="button"
                  onClick={() =>
                    setBatchEdits((prev) => [
                      ...prev,
                      { path: "", find: "", replace: "", replace_all: false },
                    ])
                  }
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2 py-1 text-[11.5px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)]"
                >
                  <Plus className="h-3 w-3" />
                  Add edit
                </button>
              </div>
              <div className="space-y-2">
                {batchEdits.map((edit, idx) => (
                  <div key={idx} className="grid grid-cols-[1fr_1fr_1fr_auto] gap-2">
                    <input
                      type="text"
                      placeholder="File path"
                      value={edit.path}
                      onChange={(e) =>
                        setBatchEdits((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, path: e.target.value } : item,
                          ),
                        )
                      }
                      className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                    <input
                      type="text"
                      placeholder="Find"
                      value={edit.find}
                      onChange={(e) =>
                        setBatchEdits((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, find: e.target.value } : item,
                          ),
                        )
                      }
                      className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                    <input
                      type="text"
                      placeholder="Replace"
                      value={edit.replace}
                      onChange={(e) =>
                        setBatchEdits((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, replace: e.target.value } : item,
                          ),
                        )
                      }
                      className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                    />
                    <button
                      type="button"
                      onClick={() =>
                        setBatchEdits((prev) => prev.filter((_, i) => i !== idx))
                      }
                      className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-1.5 text-[var(--color-ink-muted)] hover:text-[var(--color-error)]"
                      aria-label="Remove edit"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
              <div className="mt-3 flex justify-end">
                <button
                  type="button"
                  disabled={batchBusy}
                  onClick={() => void handleApplyBatch()}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-1.5 text-[12.5px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                >
                  {batchBusy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Wrench className="h-3.5 w-3.5" />
                  )}
                  Apply batch edit
                </button>
              </div>
            </div>
          </section>

          {/* Scheduled reports */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center gap-2">
              <Clock className="h-4 w-4 text-[var(--color-primary)]" />
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                Scheduled reports
              </h2>
            </div>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
              Recurring RAG-grounded reports are generated in the background and written to your workspace with backups.
            </p>

            <div className="mt-4 grid gap-2.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
              <div className="grid grid-cols-[1fr_1fr] gap-2.5">
                <input
                  type="text"
                  placeholder="Report name"
                  value={schedName}
                  onChange={(e) => setSchedName(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                />
                <input
                  type="text"
                  placeholder="Output path (e.g. reports/weekly.md)"
                  value={schedPath}
                  onChange={(e) => setSchedPath(e.target.value)}
                  className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 font-mono text-[12.5px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                />
              </div>
              <input
                type="text"
                placeholder="Prompt, e.g. Summarize changes and key risks across my workspace"
                value={schedPrompt}
                onChange={(e) => setSchedPrompt(e.target.value)}
                className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
              />
              <div className="flex items-end justify-between gap-3">
                <label className="flex flex-col gap-1 text-[11.5px] text-[var(--color-ink-muted)]">
                  Interval
                  <select
                    value={schedMinutes}
                    onChange={(e) => setSchedMinutes(Number(e.target.value))}
                    className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-1.5 text-[13px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                  >
                    <option value={60}>Every hour</option>
                    <option value={360}>Every 6 hours</option>
                    <option value={1440}>Daily</option>
                    <option value={10080}>Weekly</option>
                  </select>
                </label>
                <button
                  type="button"
                  disabled={schedBusy}
                  onClick={() => void handleCreateSchedule()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 py-1.5 text-[12.5px] font-medium text-white hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
                >
                  {schedBusy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Plus className="h-3.5 w-3.5" />
                  )}
                  Add schedule
                </button>
              </div>
            </div>

            {schedules.length > 0 && (
              <div className="mt-4 divide-y divide-[var(--color-outline-variant)] rounded-lg border border-[var(--color-outline-variant)]">
                {schedules.map((s) => (
                  <div key={s.id} className="flex flex-wrap items-center gap-2 px-3.5 py-2.5 text-[12.5px]">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="font-medium text-[var(--color-ink)]">{s.name}</span>
                        <span
                          className={`rounded px-1.5 py-0.5 font-mono text-[10.5px] ${
                            s.enabled
                              ? "bg-[var(--color-secondary-container)] text-[var(--color-primary)]"
                              : "bg-[var(--color-surface-container)] text-[var(--color-ink-muted)]"
                          }`}
                        >
                          {s.enabled ? "enabled" : "paused"}
                        </span>
                        {s.last_status && (
                          <span
                            className={`font-mono text-[10.5px] ${
                              s.last_status === "ok"
                                ? "text-[var(--color-primary)]"
                                : "text-[var(--color-error)]"
                            }`}
                          >
                            {s.last_status}
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 truncate font-mono text-[11px] text-[var(--color-ink-muted)]">
                        every {s.interval_minutes}m | {s.output_path} | next {formatTime(s.next_run_at)}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        disabled={schedBusy}
                        onClick={() => void handleRunSchedule(s.id)}
                        className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-1.5 text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
                        title="Run now"
                      >
                        <Play className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleToggleSchedule(s)}
                        className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-1.5 text-[var(--color-ink)] hover:bg-[var(--color-surface-container)]"
                        title={s.enabled ? "Pause" : "Enable"}
                      >
                        {s.enabled ? (
                          <Pause className="h-3.5 w-3.5" />
                        ) : (
                          <Play className="h-3.5 w-3.5" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleDeleteSchedule(s.id)}
                        className="rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-1.5 text-[var(--color-ink-muted)] hover:text-[var(--color-error)]"
                        title="Delete schedule"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Backups & Undo History */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center justify-between gap-3">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Action backups &amp; undo history
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Every file edit or PDF mutation saves a snapshot in <span className="font-mono">.assistant_backups</span>, grouped by chat session.
                </p>
              </div>
              <button
                type="button"
                disabled={backups.length === 0 || undoing}
                onClick={() => void handleUndoLast()}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-40"
              >
                <Undo2 className="h-3.5 w-3.5" />
                {undoing ? "Undoing..." : "Undo last"}
              </button>
            </div>

            {groupedSessions.length > 0 && (
              <div className="mt-4 flex flex-wrap items-center gap-2">
                <span className="text-[12px] text-[var(--color-ink-muted)]">Undo by session:</span>
                {groupedSessions.slice(0, 6).map((sessionId) => (
                  <button
                    key={sessionId}
                    type="button"
                    disabled={undoingSession === sessionId}
                    onClick={() => void handleUndoSession(sessionId)}
                    className="inline-flex items-center gap-1 rounded-md border border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-2 py-1 font-mono text-[11px] text-[var(--color-ink-secondary)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                    title={`Undo all actions in session ${sessionId}`}
                  >
                    <Undo2 className="h-3 w-3" />
                    {undoingSession === sessionId
                      ? "Undoing..."
                      : `${sessionId.slice(0, 8)} (${backups.filter((b) => b.session_id === sessionId).length})`}
                  </button>
                ))}
              </div>
            )}

            {backups.length > 0 && (
              <div className="mt-4 divide-y divide-[var(--color-outline-variant)] rounded-lg border border-[var(--color-outline-variant)]">
                {backups.slice(0, 8).map((b) => (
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
                      {b.session_id && (
                        <span className="ml-2 font-mono text-[10.5px] text-[var(--color-ink-muted)]">
                          session {b.session_id.slice(0, 8)}
                        </span>
                      )}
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
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">
                  Search quality &amp; evaluation
                </h2>
                <p className="mt-1 text-[13.5px] text-[var(--color-ink-muted)]">
                  Run an evaluation dataset to measure Hit@K, Recall@K, MRR, and nDCG@K, get tuning feedback, and track run history.
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <select
                  value={evalDataset}
                  onChange={(e) => setEvalDataset(e.target.value)}
                  className="max-w-[220px] rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 font-mono text-[12px] text-[var(--color-ink)] focus:border-[#9eb4a6] focus:outline-none"
                >
                  {evalDatasets.length === 0 && (
                    <option value="eval/sample_dataset.json">sample_dataset.json</option>
                  )}
                  {evalDatasets.map((d) => (
                    <option key={d.path} value={d.path}>
                      {d.name} ({d.case_count})
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={evalRunning}
                  onClick={() => void handleRunEval()}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
                >
                  {evalRunning ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <FlaskConical className="h-3.5 w-3.5 text-[var(--color-primary)]" />
                  )}
                  {evalRunning ? "Running..." : "Run benchmark"}
                </button>
              </div>
            </div>

            {evalResult && (
              <div className="mt-4 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] p-4">
                <div className="flex items-center justify-between">
                  <span className="text-[12.5px] font-medium text-[var(--color-ink)]">
                    {evalResult.dataset_name ?? "Latest run"} ({evalResult.total_cases} cases)
                  </span>
                  {evalResult.created_at && (
                    <span className="font-mono text-[11px] text-[var(--color-ink-muted)]">
                      {formatTime(evalResult.created_at)}
                    </span>
                  )}
                </div>
                <div className="mt-3 grid grid-cols-4 gap-3 font-mono text-[12.5px]">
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
                {evalResult.feedback.length > 0 && (
                  <ul className="mt-3 space-y-1 border-t border-[var(--color-outline-variant)] pt-3 text-[12.5px] text-[var(--color-ink-secondary)]">
                    {evalResult.feedback.map((tip) => (
                      <li key={tip}>- {tip}</li>
                    ))}
                  </ul>
                )}
                {evalResult.cases.some((c) => !c.hit) && (
                  <div className="mt-3 space-y-1 border-t border-[var(--color-outline-variant)] pt-3">
                    {evalResult.cases
                      .filter((c) => !c.hit)
                      .slice(0, 5)
                      .map((c) => (
                        <div key={c.query} className="text-[12px] text-[var(--color-error)]">
                          Miss: {c.query} (retrieved: {c.retrieved_files.join(", ") || "none"})
                        </div>
                      ))}
                  </div>
                )}
              </div>
            )}

            {evalHistory.length > 0 && (
              <div className="mt-4">
                <div className="mb-2 text-[12px] font-medium text-[var(--color-ink-muted)]">
                  Run history
                </div>
                <div className="divide-y divide-[var(--color-outline-variant)] rounded-lg border border-[var(--color-outline-variant)]">
                  {evalHistory.slice(0, 6).map((run) => (
                    <div
                      key={run.id}
                      className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 font-mono text-[11.5px]"
                    >
                      <span className="truncate text-[var(--color-ink)]">
                        {run.dataset_name} ({run.total_cases} cases)
                      </span>
                      <span className="text-[var(--color-ink-muted)]">
                        Hit {(run.hit_rate * 100).toFixed(0)}% | R {(run.mean_recall * 100).toFixed(0)}% | MRR{" "}
                        {run.mrr.toFixed(2)} | nDCG {run.mean_ndcg.toFixed(2)}
                      </span>
                      <span className="text-[var(--color-ink-muted)]">
                        {formatTime(run.created_at)}
                      </span>
                    </div>
                  ))}
                </div>
              </div>
            )}
          </section>

          {/* Data & Clear index */}
          <section className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6">
            <div className="flex items-center gap-2">
              <Database className="h-4 w-4 text-[var(--color-primary)]" />
              <h2 className="text-[15px] font-semibold text-[var(--color-ink)]">Data</h2>
            </div>
            <p className="mt-1.5 text-[13.5px] leading-relaxed text-[var(--color-ink-muted)]">
              Your documents stay on this machine and are indexed locally in PostgreSQL. Supported formats now include PDF, DOCX, PPTX, XLSX, CSV, HTML, Markdown, text, images (OCR when Tesseract is available), emails (.eml/.msg), and audio/video metadata with sidecar transcripts.
            </p>
            <div className="mt-5 flex items-center justify-between border-t border-[var(--color-outline-variant)] pt-4">
              <span className="text-[13.5px] text-[var(--color-ink-muted)]">
                {settings
                  ? `${settings.indexed_count} indexed | ${settings.processing_count} processing | ${settings.failed_count} failed`
                  : "Loading..."}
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
        open={resetUsageModalOpen}
        title="Reset usage history?"
        description="This permanently deletes the token/cost usage ledger from PostgreSQL and resets budget tracking. Cached responses are not affected. This cannot be undone."
        confirmLabel="Reset usage"
        destructive
        busy={resettingUsage}
        onCancel={() => setResetUsageModalOpen(false)}
        onConfirm={() => void handleResetUsage()}
      />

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
