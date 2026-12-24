import type { SourceItem } from "../api/types";

export interface Message {
  id: string;
  role: "user" | "assistant";
  content: string;
  sources?: SourceItem[];
  touchedPaths?: string[];
  effectiveQuery?: string | null;
  usage?: {
    inputTokens: number;
    outputTokens: number;
    cached: boolean;
  };
  budgetWarning?: string | null;
  /** True while assistant tokens are still streaming into this message. */
  streaming?: boolean;
  /** True when the user stopped generation; `content` holds the partial answer. */
  stopped?: boolean;
  createdAt: number;
}

export interface ChatThread {
  id: string;
  title: string;
  messages: Message[];
  updatedAt: number;
}

const STORAGE_KEY = "folio.chats.v1";

export function loadThreads(): ChatThread[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as ChatThread[];
    if (!Array.isArray(parsed)) return [];
    // A reload can interrupt an in-flight stream; persisted messages are never
    // still streaming after the page reloads.
    return parsed.map((thread) => ({
      ...thread,
      messages: (thread.messages ?? []).map((m) =>
        m.streaming ? { ...m, streaming: false } : m,
      ),
    }));
  } catch {
    return [];
  }
}

export function saveThreads(threads: ChatThread[]): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(threads));
  } catch {
    // ignore storage quota errors
  }
}

export function createThread(): ChatThread {
  return {
    id: crypto.randomUUID(),
    title: "New chat",
    messages: [],
    updatedAt: Date.now(),
  };
}

export function deriveTitle(firstQuestion: string): string {
  const cleaned = firstQuestion.trim().replace(/\s+/g, " ");
  if (cleaned.length <= 36) return cleaned;
  return `${cleaned.slice(0, 34).trimEnd()}…`;
}
