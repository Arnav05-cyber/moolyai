import { FolderOpen, Moon, Plus, Settings, Sun, Trash2 } from "lucide-react";
import type { ChatThread } from "../store/chats";

export type AppView = "chat" | "library" | "settings";

interface SidebarProps {
  activeView: AppView;
  threads: ChatThread[];
  activeThreadId: string | null;
  backendOnline: boolean | null;
  processingCount: number;
  failedCount: number;
  resolvedTheme: "light" | "dark";
  onToggleTheme: () => void;
  onSelectView: (view: AppView) => void;
  onNewChat: () => void;
  onSelectThread: (id: string) => void;
  onDeleteThread: (id: string) => void;
}

export function Sidebar({
  activeView,
  threads,
  activeThreadId,
  backendOnline,
  processingCount,
  failedCount,
  resolvedTheme,
  onToggleTheme,
  onSelectView,
  onNewChat,
  onSelectThread,
  onDeleteThread,
}: SidebarProps) {
  return (
    <aside className="flex h-full w-[240px] shrink-0 flex-col border-r border-[var(--color-outline-variant)] bg-[var(--color-surface-container)]">
      {/* Brand header */}
      <div className="px-4 pt-5 pb-3">
        <button
          type="button"
          onClick={() => onSelectView("chat")}
          className="flex items-center gap-2 text-left text-[17px] font-semibold tracking-tight text-[var(--color-ink)] transition-opacity hover:opacity-80"
        >
          <span className="inline-flex h-6 w-6 items-center justify-center rounded-md bg-[var(--color-primary-btn)] text-[12px] font-bold text-white">
            F
          </span>
          <span>Folio</span>
        </button>

        <button
          type="button"
          onClick={onNewChat}
          className="mt-4 flex w-full items-center gap-2 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3 py-2 text-[13.5px] font-medium text-[var(--color-ink)] shadow-[0_1px_1px_rgba(0,0,0,0.03)] transition-colors hover:bg-[var(--color-surface-hover)]"
        >
          <Plus className="h-4 w-4 text-[var(--color-ink-muted)]" />
          New chat
        </button>
      </div>

      {/* Recent chats */}
      <nav className="flex-1 overflow-y-auto px-3 py-2">
        {threads.length > 0 && (
          <div className="space-y-0.5">
            {threads.map((thread) => {
              const isActive = activeView === "chat" && thread.id === activeThreadId;
              return (
                <div
                  key={thread.id}
                  className={`group flex items-center rounded-lg transition-colors ${
                    isActive
                      ? "bg-[var(--color-surface-active)] text-[var(--color-ink)]"
                      : "text-[var(--color-ink-secondary)] hover:bg-[var(--color-surface-hover)]"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onSelectThread(thread.id)}
                    className={`min-w-0 flex-1 truncate px-3 py-2 text-left text-[13.5px] ${
                      isActive ? "font-medium" : "font-normal"
                    }`}
                    title={thread.title}
                  >
                    {thread.title}
                  </button>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      onDeleteThread(thread.id);
                    }}
                    className="mr-1.5 hidden rounded p-1 text-[var(--color-ink-muted)] hover:bg-[var(--color-surface-active)] hover:text-[var(--color-error)] group-hover:block"
                    aria-label={`Delete chat ${thread.title}`}
                    title="Delete chat"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </nav>

      {/* Bottom workspace navigation */}
      <div className="border-t border-[var(--color-outline-variant)] px-3 py-3">
        <div className="space-y-0.5">
          <button
            type="button"
            onClick={() => onSelectView("library")}
            className={`flex w-full items-center justify-between rounded-lg px-3 py-2 text-[13.5px] transition-colors ${
              activeView === "library"
                ? "bg-[var(--color-surface-active)] font-medium text-[var(--color-ink)]"
                : "text-[var(--color-ink-secondary)] hover:bg-[var(--color-surface-hover)]"
            }`}
          >
            <span className="flex items-center gap-2.5">
              <FolderOpen className="h-4 w-4 text-[var(--color-secondary)]" />
              Library
            </span>
            {processingCount > 0 ? (
              <span className="inline-flex h-2 w-2 rounded-full bg-[var(--color-primary)]" title={`${processingCount} processing`} />
            ) : failedCount > 0 ? (
              <span className="rounded bg-[var(--color-error-container)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--color-error)]">
                {failedCount}
              </span>
            ) : null}
          </button>

          <button
            type="button"
            onClick={() => onSelectView("settings")}
            className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-[13.5px] transition-colors ${
              activeView === "settings"
                ? "bg-[var(--color-surface-active)] font-medium text-[var(--color-ink)]"
                : "text-[var(--color-ink-secondary)] hover:bg-[var(--color-surface-hover)]"
            }`}
          >
            <Settings className="h-4 w-4 text-[var(--color-secondary)]" />
            Settings
          </button>
        </div>

        {/* Status + quick theme toggle */}
        <div className="mt-2.5 flex items-center justify-between px-3 text-[11.5px] text-[var(--color-ink-muted)]">
          <div className="flex items-center gap-2">
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                backendOnline === true
                  ? "bg-[var(--color-primary)]"
                  : backendOnline === false
                    ? "bg-[var(--color-error)]"
                    : "bg-[var(--color-outline)]"
              }`}
            />
            <span>
              {backendOnline === true
                ? "Local RAG connected"
                : backendOnline === false
                  ? "RAG service offline"
                  : "Connecting…"}
            </span>
          </div>

          <button
            type="button"
            onClick={onToggleTheme}
            className="rounded-md p-1 text-[var(--color-ink-muted)] transition-colors hover:bg-[var(--color-surface-hover)] hover:text-[var(--color-ink)]"
            aria-label={resolvedTheme === "dark" ? "Switch to light mode" : "Switch to dark mode"}
            title={resolvedTheme === "dark" ? "Switch to light mode" : "Switch to dark mode"}
          >
            {resolvedTheme === "dark" ? (
              <Sun className="h-3.5 w-3.5" />
            ) : (
              <Moon className="h-3.5 w-3.5" />
            )}
          </button>
        </div>
      </div>
    </aside>
  );
}
