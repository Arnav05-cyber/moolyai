import type {
  ActionAck,
  ActionTemplate,
  ApplyTemplateRequest,
  BackupItem,
  BatchPatchEdit,
  CacheStats,
  CleanupResponse,
  CreateScheduleRequest,
  EvalDataset,
  EvalRun,
  ReportSchedule,
  UndoSessionResponse,
  UsageEvent,
  UsageSummary,
  WorkspaceStatus,
  ChatJobEvent,
  ChatJobResponse,
  ChatJobStart,
  ChatRequest,
  ChatResponse,
  ClearIndexResponse,
  DeleteDocumentResponse,
  DocumentDetail,
  DocumentSummary,
  EvalSummary,
  FolderPreview,
  HealthResponse,
  SettingsResponse,
  UndoResponse,
  UpdateSettingsRequest,
  UploadResponse,
  WorkspaceContent,
  WorkspaceFileEntry,
  WorkspaceFolderResponse,
} from "./types";

const API_BASE =
  (import.meta.env.VITE_API_BASE_URL as string | undefined)?.replace(/\/$/, "") ??
  "http://127.0.0.1:3001";

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(`${API_BASE}${path}`, {
    ...init,
    headers: {
      ...(init?.body instanceof FormData ? {} : { "Content-Type": "application/json" }),
      ...init?.headers,
    },
  });

  if (!res.ok) {
    let message = `Request failed (${res.status})`;
    try {
      const body = (await res.json()) as { error?: string };
      if (body.error) message = body.error;
    } catch {
      // ignore non-json error body
    }
    throw new Error(message);
  }

  return (await res.json()) as T;
}

async function* streamChatJobEvents(
  jobId: string,
  signal?: AbortSignal,
): AsyncGenerator<ChatJobEvent> {
  const res = await fetch(
    `${API_BASE}/api/chat/jobs/${encodeURIComponent(jobId)}/events`,
    {
      method: "GET",
      headers: { Accept: "text/event-stream" },
      signal,
    },
  );

  if (!res.ok) {
    let message = `Request failed (${res.status})`;
    try {
      const body = (await res.json()) as { error?: string };
      if (body.error) message = body.error;
    } catch {
      // ignore non-json error body
    }
    throw new Error(message);
  }
  if (!res.body) {
    throw new Error("Chat job event stream is not readable");
  }

  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let dataLines: string[] = [];

  const consumeLine = (rawLine: string): ChatJobEvent | null => {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    if (line === "") {
      if (dataLines.length === 0) return null;
      const payload = dataLines.join("\n");
      dataLines = [];
      try {
        return JSON.parse(payload) as ChatJobEvent;
      } catch {
        return null;
      }
    }
    if (line.startsWith(":") || !line.startsWith("data:")) return null;
    const data = line.slice(5);
    dataLines.push(data.startsWith(" ") ? data.slice(1) : data);
    return null;
  };

  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let newlineIndex: number;
      while ((newlineIndex = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, newlineIndex);
        buffer = buffer.slice(newlineIndex + 1);
        const event = consumeLine(line);
        if (event) yield event;
      }
    }
    buffer += decoder.decode();
    if (buffer.length > 0) {
      const event = consumeLine(buffer);
      if (event) yield event;
    }
    const trailing = consumeLine("");
    if (trailing) yield trailing;
  } finally {
    try {
      await reader.cancel();
    } catch {
      // ignore stream cancellation errors
    }
    reader.releaseLock();
  }
}

export const api = {
  baseUrl: API_BASE,

  health: () => request<HealthResponse>("/api/health"),

  chat: (payload: ChatRequest) =>
    request<ChatResponse>("/api/chat", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  startChatJob: (payload: ChatRequest) =>
    request<ChatJobStart>("/api/chat/jobs", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getChatJob: (jobId: string) =>
    request<ChatJobResponse>(`/api/chat/jobs/${encodeURIComponent(jobId)}`),

  streamChatJobEvents: (jobId: string, signal?: AbortSignal) =>
    streamChatJobEvents(jobId, signal),

  cancelChatJob: (jobId: string) =>
    request<ActionAck>(`/api/chat/jobs/${encodeURIComponent(jobId)}/cancel`, {
      method: "POST",
    }),

  decideApproval: (approvalId: string, approve: boolean) =>
    request<ActionAck>(`/api/approvals/${encodeURIComponent(approvalId)}`, {
      method: "POST",
      body: JSON.stringify({ approve }),
    }),

  listBackups: () => request<BackupItem[]>("/api/backups"),

  undoLastAction: () =>
    request<UndoResponse>("/api/backups/undo", {
      method: "POST",
    }),

  listDocuments: (params?: { q?: string; status?: string; file_type?: string }) => {
    const qs = new URLSearchParams();
    if (params?.q?.trim()) qs.set("q", params.q.trim());
    if (params?.status) qs.set("status", params.status);
    if (params?.file_type) qs.set("file_type", params.file_type);
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    return request<DocumentSummary[]>(`/api/documents${suffix}`);
  },

  uploadDocuments: (files: File[]) => {
    const form = new FormData();
    for (const file of files) {
      form.append("files", file, file.name);
    }
    return request<UploadResponse>("/api/documents/upload", {
      method: "POST",
      body: form,
    });
  },

  retryDocument: (id: string) =>
    request<ActionAck>(`/api/documents/${encodeURIComponent(id)}/retry`, {
      method: "POST",
    }),

  getDocument: (id: string) =>
    request<DocumentDetail>(`/api/documents/${encodeURIComponent(id)}`),

  deleteDocument: (id: string, deleteFile = false) =>
    request<DeleteDocumentResponse>(
      `/api/documents/${encodeURIComponent(id)}?delete_file=${deleteFile}`,
      { method: "DELETE" },
    ),

  clearIndex: () =>
    request<ClearIndexResponse>("/api/documents", {
      method: "DELETE",
    }),

  getSettings: () => request<SettingsResponse>("/api/settings"),

  updateSettings: (payload: UpdateSettingsRequest) =>
    request<SettingsResponse>("/api/settings", {
      method: "PATCH",
      body: JSON.stringify(payload),
    }),

  previewFolder: (path: string) =>
    request<FolderPreview>("/api/workspace/preview", {
      method: "POST",
      body: JSON.stringify({ path }),
    }),

  changeWatchedFolder: (path: string) =>
    request<WorkspaceFolderResponse>("/api/workspace/folder", {
      method: "POST",
      body: JSON.stringify({ path }),
    }),

  listWorkspaceFiles: () => request<WorkspaceFileEntry[]>("/api/workspace/files"),

  applyIndexConsent: (mode: "all" | "selected" | "off", paths: string[] = []) =>
    request<ActionAck>("/api/workspace/index", {
      method: "POST",
      body: JSON.stringify({ mode, paths }),
    }),

  getWorkspaceContent: (path: string) =>
    request<WorkspaceContent>(`/api/workspace/content?path=${encodeURIComponent(path)}`),

  saveWorkspaceContent: (path: string, content: string) =>
    request<ActionAck>("/api/workspace/content", {
      method: "PUT",
      body: JSON.stringify({ path, content }),
    }),

  workspaceFileUrl: (path: string, cacheBust?: number) => {
    const base = `${API_BASE}/api/workspace/file?path=${encodeURIComponent(path)}`;
    return cacheBust ? `${base}&v=${cacheBust}` : base;
  },

  runEval: (payload: { dataset_path?: string; top_k?: number }) =>
    request<EvalSummary>("/api/eval/run", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  listEvalHistory: () => request<EvalRun[]>("/api/eval/history"),

  listEvalDatasets: () => request<EvalDataset[]>("/api/eval/datasets"),

  getCacheStats: () => request<CacheStats>("/api/cache/stats"),

  clearCache: () =>
    request<CacheStats>("/api/cache/clear", {
      method: "POST",
    }),

  getUsageSummary: () => request<UsageSummary>("/api/usage/summary"),

  listUsageEvents: (limit = 50) =>
    request<UsageEvent[]>(`/api/usage/events?limit=${limit}`),

  resetUsage: () =>
    request<ActionAck>("/api/usage/reset", {
      method: "POST",
    }),

  getWorkspaceStatus: () => request<WorkspaceStatus>("/api/workspace/status"),

  cleanupWorkspace: () =>
    request<CleanupResponse>("/api/workspace/cleanup", {
      method: "POST",
    }),

  listActionTemplates: () => request<ActionTemplate[]>("/api/actions/templates"),

  applyActionTemplate: (payload: ApplyTemplateRequest) =>
    request<ActionAck>("/api/actions/templates/apply", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  applyBatchPatch: (edits: BatchPatchEdit[]) =>
    request<ActionAck>("/api/actions/batch-patch", {
      method: "POST",
      body: JSON.stringify({ edits }),
    }),

  undoSessionActions: (sessionId: string) =>
    request<UndoSessionResponse>("/api/actions/undo-session", {
      method: "POST",
      body: JSON.stringify({ session_id: sessionId }),
    }),

  listSchedules: () => request<ReportSchedule[]>("/api/schedules"),

  createSchedule: (payload: CreateScheduleRequest) =>
    request<ReportSchedule>("/api/schedules", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  updateSchedule: (id: string, enabled: boolean) =>
    request<ReportSchedule>(`/api/schedules/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: JSON.stringify({ enabled }),
    }),

  deleteSchedule: (id: string) =>
    request<ActionAck>(`/api/schedules/${encodeURIComponent(id)}`, {
      method: "DELETE",
    }),

  runScheduleNow: (id: string) =>
    request<ActionAck>(`/api/schedules/${encodeURIComponent(id)}/run`, {
      method: "POST",
    }),

  openWatchedFolder: () =>
    request<ActionAck>("/api/workspace/open", {
      method: "POST",
    }),
};
