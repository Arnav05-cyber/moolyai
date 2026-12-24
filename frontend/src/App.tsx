import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./api/client";
import type {
  ChatResponse,
  CitationFocus,
  PendingApproval,
  SettingsResponse,
  SourceItem,
} from "./api/types";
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
  const [cancelling, setCancelling] = useState(false);
  const activeJobIdRef = useRef<string | null>(null);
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
    setCancelling(false);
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

    let assistantId: string | null = null;

    const updateAssistant = (patch: (message: Message) => Message) => {
      if (!assistantId) return;
      const id = assistantId;
      setThreads((prev) =>
        prev.map((t) =>
          t.id === threadId
            ? {
                ...t,
                messages: t.messages.map((m) => (m.id === id ? patch(m) : m)),
                updatedAt: Date.now(),
              }
            : t,
        ),
      );
    };

    const showApproval = (approval: PendingApproval) => {
      setPendingApproval(approval);
      // Automatically pop open the target file in the side panel for Proposed Changes diff!
      const firstTarget = approval.targets[0];
      if (
        firstTarget &&
        !firstTarget.includes(":\\") &&
        !firstTarget.includes(":/")
      ) {
        setPanelDoc({ path: firstTarget, documentId: null });
      }
    };

    const finalizeDone = (resp: ChatResponse) => {
      setPendingApproval(null);
      updateAssistant((m) => ({
        ...m,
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
        streaming: false,
        stopped: false,
      }));
      // Automatically open the latest touched/opened/edited file side-by-side!
      if (resp.touched_paths && resp.touched_paths.length > 0) {
        const latest = resp.touched_paths[resp.touched_paths.length - 1];
        openDocumentPanel(latest, null);
      }
      setBackendOnline(true);
    };

    const finalizeCancelled = (partialAnswer: string) => {
      setPendingApproval(null);
      updateAssistant((m) => ({
        ...m,
        content: partialAnswer || m.content,
        streaming: false,
        stopped: true,
      }));
    };

    try {
      const start = await api.startChatJob({
        message: text,
        history: priorHistory,
        top_k: topK,
        model,
      });
      const jobId = start.job_id;
      activeJobIdRef.current = jobId;

      assistantId = crypto.randomUUID();
      const assistantMsgId = assistantId;
      const assistantMsg: Message = {
        id: assistantMsgId,
        role: "assistant",
        content: "",
        streaming: true,
        createdAt: Date.now(),
      };
      setThreads((prev) =>
        prev.map((t) =>
          t.id === threadId
            ? {
                ...t,
                messages: [...t.messages, assistantMsg],
                updatedAt: Date.now(),
              }
            : t,
        ),
      );

      // Sequence 0 is the initial snapshot when no job event has been emitted yet.
      let lastSeq = -1;
      let terminal = false;

      for await (const event of api.streamChatJobEvents(jobId)) {
        // Snapshot replay / lag resync can overlap live events; sequence numbers
        // let us drop anything already reflected in the UI.
        if (event.seq <= lastSeq) continue;
        lastSeq = event.seq;

        switch (event.type) {
          case "snapshot": {
            if (event.status === "awaiting_approval" && event.pending_approval) {
              showApproval(event.pending_approval);
            } else {
              setPendingApproval(null);
            }
            updateAssistant((m) => ({ ...m, content: event.partial_answer }));
            if (event.status === "done" && event.response) {
              finalizeDone(event.response);
              terminal = true;
            } else if (event.status === "error") {
              throw new Error(event.error || "Assistant request failed");
            } else if (event.status === "cancelled") {
              finalizeCancelled(event.partial_answer);
              terminal = true;
            }
            break;
          }
          case "delta":
            updateAssistant((m) => ({ ...m, content: m.content + event.text }));
            break;
          case "reset":
            updateAssistant((m) => ({ ...m, content: "" }));
            break;
          case "approval":
            showApproval(event.pending_approval);
            break;
          case "running":
            setPendingApproval(null);
            break;
          case "done":
            finalizeDone(event.response);
            terminal = true;
            break;
          case "error":
            throw new Error(event.error || "Assistant request failed");
          case "cancelled":
            finalizeCancelled(event.partial_answer);
            terminal = true;
            break;
        }

        if (terminal) break;
      }

      if (!terminal) {
        // Defensive resync if the SSE connection closed without a terminal event.
        const job = await api.getChatJob(jobId);
        if (job.status === "done" && job.response) {
          finalizeDone(job.response);
          terminal = true;
        } else if (job.status === "cancelled") {
          finalizeCancelled(job.partial_answer ?? "");
          terminal = true;
        } else if (job.status === "error") {
          throw new Error(job.error || "Assistant request failed");
        }
      }
      if (!terminal) {
        throw new Error("Chat stream ended unexpectedly");
      }
    } catch (e) {
      setPendingApproval(null);
      setChatError(
        e instanceof Error
          ? e.message
          : "Could not reach the local RAG service. Is `cargo run -- --serve` running?",
      );
    } finally {
      activeJobIdRef.current = null;
      setSending(false);
      setCancelling(false);
      if (assistantId) {
        const id = assistantId;
        setThreads((prev) =>
          prev.map((t) =>
            t.id === threadId
              ? {
                  ...t,
                  messages: t.messages
                    .filter((m) => m.id !== id || m.content.trim().length > 0)
                    .map((m) =>
                      m.id === id && m.streaming ? { ...m, streaming: false } : m,
                    ),
                  updatedAt: Date.now(),
                }
              : t,
          ),
        );
      }
    }
  };

  const handleStop = useCallback(async () => {
    const jobId = activeJobIdRef.current;
    if (!jobId || cancelling) return;
    setCancelling(true);
    try {
      await api.cancelChatJob(jobId);
      // `cancelling` stays true until the job emits `cancelled` and the SSE loop exits.
    } catch (e) {
      const message = e instanceof Error ? e.message : "Failed to stop generation";
      // A race where generation finished just before Stop was clicked is benign.
      if (!/already finished/i.test(message)) {
        setChatError(message);
      }
      setCancelling(false);
    }
  }, [cancelling]);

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
            cancelling={cancelling}
            pendingApproval={pendingApproval}
            error={chatError}
            onSend={(m) => void handleSend(m)}
            onStop={() => void handleStop()}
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
