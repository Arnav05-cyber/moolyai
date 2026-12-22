import { useCallback, useEffect, useState } from "react";
import { api } from "./api/client";
import type { CitationFocus, PendingApproval, SettingsResponse, SourceItem } from "./api/types";
import { DocumentPanel } from "./components/DocumentPanel";
import { Sidebar, type AppView } from "./components/Sidebar";
import {
  createThread,
  deriveTitle,
  loadThreads,
  saveThreads,
  type ChatThread,
  type Message,
} from "./store/chats";
import {
  applyThemeMode,
  loadThemeMode,
  type ThemeMode,
} from "./store/theme";
import { ChatView } from "./views/ChatView";
import { LibraryView } from "./views/LibraryView";
import { SettingsView } from "./views/SettingsView";

interface OpenPanelState {
  path: string;
  documentId?: string | null;
  citation?: CitationFocus | null;
}

export function App() {
  const [activeView, setActiveView] = useState<AppView>("chat");
  const [threads, setThreads] = useState<ChatThread[]>(() => loadThreads());
  const [activeThreadId, setActiveThreadId] = useState<string | null>(
    () => loadThreads()[0]?.id ?? null,
  );
  const [sending, setSending] = useState(false);
  const [pendingApproval, setPendingApproval] = useState<PendingApproval | null>(null);
  const [chatError, setChatError] = useState<string | null>(null);
  const [backendOnline, setBackendOnline] = useState<boolean | null>(null);
  const [watchedFolder, setWatchedFolder] = useState("C:\\assistant");
  const [autoIndex, setAutoIndex] = useState(true);
  const [processingCount, setProcessingCount] = useState(0);
  const [failedCount, setFailedCount] = useState(0);
  const [topK, setTopK] = useState<number | undefined>(undefined);
  const [model, setModel] = useState<string | undefined>(undefined);

  // Side-by-side Document Preview / Editor panel (Claude-style artifact pane)
  const [panelDoc, setPanelDoc] = useState<OpenPanelState | null>(null);
  const [panelRevision, setPanelRevision] = useState(0);

  // Light / Dark / System theme state
  const [themeMode, setThemeMode] = useState<ThemeMode>(() => loadThemeMode());
  const [resolvedTheme, setResolvedTheme] = useState<"light" | "dark">(() =>
    applyThemeMode(loadThemeMode()),
  );

  useEffect(() => {
    setResolvedTheme(applyThemeMode(themeMode));
    if (themeMode !== "system" || !window.matchMedia) return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = () => setResolvedTheme(applyThemeMode("system"));
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, [themeMode]);

  const handleToggleTheme = useCallback(() => {
    setThemeMode(resolvedTheme === "dark" ? "light" : "dark");
  }, [resolvedTheme]);

  useEffect(() => {
    saveThreads(threads);
  }, [threads]);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const health = await api.health();
        if (cancelled) return;
        setBackendOnline(health.db === "connected");
        setWatchedFolder(health.watched_folder);
        const s = await api.getSettings();
        if (cancelled) return;
        setProcessingCount(s.processing_count);
        setFailedCount(s.failed_count);
        setTopK(s.retrieval_top_k);
        setModel(s.completion_model);
        setAutoIndex(s.auto_index);
      } catch {
        if (!cancelled) setBackendOnline(false);
      }
    };
    void poll();
    const id = setInterval(() => void poll(), 15_000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, []);

  const activeThread = threads.find((t) => t.id === activeThreadId) ?? null;

  const openDocumentPanel = useCallback((path: string, documentId?: string | null) => {
    setPanelDoc({ path, documentId: documentId ?? null, citation: null });
    setPanelRevision((r) => r + 1);
  }, []);

  const openSourcePanel = useCallback((source: SourceItem) => {
    setPanelDoc({
      path: source.file_path || source.file_name,
      documentId: source.document_id,
      citation: {
        chunkId: source.chunk_id,
        chunkIndex: source.chunk_index,
        sectionLabel: source.section_label,
        heading: source.heading,
        pageNumber: source.page_number,
        excerpt: source.content,
      },
    });
    setPanelRevision((r) => r + 1);
  }, []);

  const handleNewChat = () => {
    setChatError(null);
    setActiveThreadId(null);
    setActiveView("chat");
  };

  const handleSelectThread = (id: string) => {
    setChatError(null);
    setActiveThreadId(id);
    setActiveView("chat");
  };

  const handleDeleteThread = (id: string) => {
    setThreads((prev) => prev.filter((t) => t.id !== id));
    if (activeThreadId === id) {
      setActiveThreadId(null);
    }
  };

  const handleSend = async (text: string) => {
    setChatError(null);
    let targetThread = activeThread;

    if (!targetThread) {
      targetThread = createThread();
      targetThread.title = deriveTitle(text);
    }

    const userMsg: Message = {
      id: crypto.randomUUID(),
      role: "user",
      content: text,
      createdAt: Date.now(),
    };

    const threadId = targetThread.id;
    const priorHistory = targetThread.messages.map((m) => ({
      role: m.role,
      content: m.content,
    }));

    setThreads((prev) => {
      const exists = prev.some((t) => t.id === threadId);
      const nextThread: ChatThread = exists
        ? {
            ...targetThread!,
            title:
              targetThread!.messages.length === 0
                ? deriveTitle(text)
                : targetThread!.title,
            messages: [...targetThread!.messages, userMsg],
            updatedAt: Date.now(),
          }
        : {
            ...targetThread!,
            messages: [userMsg],
            updatedAt: Date.now(),
          };
      return [nextThread, ...prev.filter((t) => t.id !== threadId)];
    });
    setActiveThreadId(threadId);
    setSending(true);
    setPendingApproval(null);

    try {
      const { job_id } = await api.startChatJob({
        message: text,
        history: priorHistory,
        top_k: topK,
        model,
      });

      while (true) {
        await new Promise((resolve) => setTimeout(resolve, 450));
        const job = await api.getChatJob(job_id);

        if (job.status === "awaiting_approval" && job.pending_approval) {
          setPendingApproval(job.pending_approval);
          // Automatically pop open the target file in the side panel for Proposed Changes diff!
          const firstTarget = job.pending_approval.targets[0];
          if (firstTarget && !firstTarget.includes(":\\") && !firstTarget.includes(":/")) {
            setPanelDoc({ path: firstTarget, documentId: null });
          }
          continue;
        }

        if (job.status === "running") {
          setPendingApproval(null);
          continue;
        }

        setPendingApproval(null);

        if (job.status === "done" && job.response) {
          const resp = job.response;
          const assistantMsg: Message = {
            id: crypto.randomUUID(),
            role: "assistant",
            content: resp.answer,
            sources: resp.sources,
            touchedPaths: resp.touched_paths,
            effectiveQuery: resp.effective_query,
            usage: {
              inputTokens: resp.input_tokens,
              outputTokens: resp.output_tokens,
              cached: resp.cached,
            },
            budgetWarning: resp.budget_warning ?? null,
            createdAt: Date.now(),
          };

          setThreads((prev) =>
            prev.map((t) =>
              t.id === threadId
                ? { ...t, messages: [...t.messages, assistantMsg], updatedAt: Date.now() }
                : t,
            ),
          );

          // Automatically open the latest touched/opened/edited file side-by-side!
          if (resp.touched_paths && resp.touched_paths.length > 0) {
            const latest = resp.touched_paths[resp.touched_paths.length - 1];
            openDocumentPanel(latest, null);
          }

          setBackendOnline(true);
          break;
        }

        throw new Error(job.error || "Assistant request failed");
      }
    } catch (e) {
      setPendingApproval(null);
      setChatError(
        e instanceof Error
          ? e.message
          : "Could not reach the local RAG service. Is `cargo run -- --serve` running?",
      );
    } finally {
      setSending(false);
    }
  };

  const handleDecideApproval = async (approvalId: string, approve: boolean) => {
    try {
      await api.decideApproval(approvalId, approve);
      setPendingApproval(null);
      if (approve && panelDoc) {
        setPanelRevision((r) => r + 1);
      }
    } catch (e) {
      setChatError(e instanceof Error ? e.message : "Failed to submit approval decision");
    }
  };

  const handleSettingsUpdated = useCallback((s: SettingsResponse) => {
    setWatchedFolder(s.watched_folder);
    setTopK(s.retrieval_top_k);
    setModel(s.completion_model);
    setAutoIndex(s.auto_index);
    setProcessingCount(s.processing_count);
    setFailedCount(s.failed_count);
  }, []);

  const handleCountsChange = useCallback((proc: number, fail: number) => {
    setProcessingCount(proc);
    setFailedCount(fail);
  }, []);

  const panelApprovalMatches =
    pendingApproval &&
    panelDoc &&
    pendingApproval.targets.some(
      (t) => t.toLowerCase() === panelDoc.path.toLowerCase(),
    )
      ? pendingApproval
      : null;

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[var(--color-surface)]">
      <Sidebar
        activeView={activeView}
        threads={threads}
        activeThreadId={activeThreadId}
        backendOnline={backendOnline}
        processingCount={processingCount}
        failedCount={failedCount}
        resolvedTheme={resolvedTheme}
        onToggleTheme={handleToggleTheme}
        onSelectView={setActiveView}
        onNewChat={handleNewChat}
        onSelectThread={handleSelectThread}
        onDeleteThread={handleDeleteThread}
      />

      <main className="min-w-0 flex-1 overflow-hidden">
        {activeView === "chat" && (
          <ChatView
            thread={activeThread}
            sending={sending}
            pendingApproval={pendingApproval}
            error={chatError}
            onSend={(m) => void handleSend(m)}
            onDecideApproval={handleDecideApproval}
            onOpenDocument={openDocumentPanel}
            onOpenSource={openSourcePanel}
          />
        )}
        {activeView === "library" && (
          <LibraryView
            watchedFolder={watchedFolder}
            autoIndex={autoIndex}
            onCountsChange={handleCountsChange}
            onAutoIndexChange={setAutoIndex}
            onOpenDocument={openDocumentPanel}
          />
        )}
        {activeView === "settings" && (
          <SettingsView
            themeMode={themeMode}
            onThemeModeChange={setThemeMode}
            onSettingsUpdated={handleSettingsUpdated}
            onIndexCleared={() => {
              setProcessingCount(0);
              setFailedCount(0);
            }}
          />
        )}
      </main>

      {panelDoc && (
        <DocumentPanel
          filePath={panelDoc.path}
          documentId={panelDoc.documentId}
          revision={panelRevision}
          citation={panelDoc.citation ?? null}
          pendingApproval={panelApprovalMatches}
          onDecideApproval={handleDecideApproval}
          onSaved={() => setPanelRevision((r) => r + 1)}
          onClose={() => setPanelDoc(null)}
        />
      )}
    </div>
  );
}

export default App;
