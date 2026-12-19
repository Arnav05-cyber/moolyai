import { useCallback, useEffect, useState } from "react";
import { api } from "./api/client";
import type { SettingsResponse } from "./api/types";
import { Sidebar, type AppView } from "./components/Sidebar";
import {
  createThread,
  deriveTitle,
  loadThreads,
  saveThreads,
  type ChatThread,
  type Message,
} from "./store/chats";
import { ChatView } from "./views/ChatView";
import { LibraryView } from "./views/LibraryView";
import { SettingsView } from "./views/SettingsView";

export function App() {
  const [activeView, setActiveView] = useState<AppView>("chat");
  const [threads, setThreads] = useState<ChatThread[]>(() => loadThreads());
  const [activeThreadId, setActiveThreadId] = useState<string | null>(
    () => loadThreads()[0]?.id ?? null,
  );
  const [sending, setSending] = useState(false);
  const [chatError, setChatError] = useState<string | null>(null);
  const [backendOnline, setBackendOnline] = useState<boolean | null>(null);
  const [watchedFolder, setWatchedFolder] = useState("C:/assistant");
  const [processingCount, setProcessingCount] = useState(0);
  const [failedCount, setFailedCount] = useState(0);
  const [topK, setTopK] = useState<number | undefined>(undefined);
  const [model, setModel] = useState<string | undefined>(undefined);

  useEffect(() => {
    saveThreads(threads);
  }, [threads]);

  // Periodically check local Rust RAG backend health + settings summary.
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

    try {
      const resp = await api.chat({
        message: text,
        history: priorHistory,
        top_k: topK,
        model,
      });

      const assistantMsg: Message = {
        id: crypto.randomUUID(),
        role: "assistant",
        content: resp.answer,
        sources: resp.sources,
        effectiveQuery: resp.effective_query,
        createdAt: Date.now(),
      };

      setThreads((prev) =>
        prev.map((t) =>
          t.id === threadId
            ? { ...t, messages: [...t.messages, assistantMsg], updatedAt: Date.now() }
            : t,
        ),
      );
      setBackendOnline(true);
    } catch (e) {
      setChatError(
        e instanceof Error
          ? e.message
          : "Could not reach the local RAG service. Is `cargo run -- --serve` running?",
      );
    } finally {
      setSending(false);
    }
  };

  const handleSettingsUpdated = useCallback((s: SettingsResponse) => {
    setWatchedFolder(s.watched_folder);
    setTopK(s.retrieval_top_k);
    setModel(s.completion_model);
    setProcessingCount(s.processing_count);
    setFailedCount(s.failed_count);
  }, []);

  const handleCountsChange = useCallback((proc: number, fail: number) => {
    setProcessingCount(proc);
    setFailedCount(fail);
  }, []);

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[var(--color-surface)]">
      <Sidebar
        activeView={activeView}
        threads={threads}
        activeThreadId={activeThreadId}
        backendOnline={backendOnline}
        processingCount={processingCount}
        failedCount={failedCount}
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
            error={chatError}
            onSend={(m) => void handleSend(m)}
          />
        )}
        {activeView === "library" && (
          <LibraryView
            watchedFolder={watchedFolder}
            onCountsChange={handleCountsChange}
          />
        )}
        {activeView === "settings" && (
          <SettingsView
            onSettingsUpdated={handleSettingsUpdated}
            onIndexCleared={() => {
              setProcessingCount(0);
              setFailedCount(0);
            }}
          />
        )}
      </main>
    </div>
  );
}

export default App;
