import type {
  ActionAck,
  ChatRequest,
  ChatResponse,
  ClearIndexResponse,
  DocumentSummary,
  HealthResponse,
  SettingsResponse,
  UpdateSettingsRequest,
  UploadResponse,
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

export const api = {
  baseUrl: API_BASE,

  health: () => request<HealthResponse>("/api/health"),

  chat: (payload: ChatRequest) =>
    request<ChatResponse>("/api/chat", {
      method: "POST",
      body: JSON.stringify(payload),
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

  deleteDocument: (id: string, deleteFile = false) =>
    request<ActionAck>(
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

  changeWatchedFolder: (path: string) =>
    request<WorkspaceFolderResponse>("/api/workspace/folder", {
      method: "POST",
      body: JSON.stringify({ path }),
    }),

  openWatchedFolder: () =>
    request<ActionAck>("/api/workspace/open", {
      method: "POST",
    }),
};
