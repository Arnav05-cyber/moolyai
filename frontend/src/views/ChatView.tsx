import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { ArrowUp, FileText, Loader2 } from "lucide-react";
import type { PendingApproval, SourceItem } from "../api/types";
import type { ChatThread, Message } from "../store/chats";
import { ApprovalCard } from "../components/ApprovalCard";
import { SourceRow } from "../components/SourceChip";

interface ChatViewProps {
  thread: ChatThread | null;
  sending: boolean;
  pendingApproval: PendingApproval | null;
  error: string | null;
  onSend: (message: string) => void;
  onDecideApproval: (approvalId: string, approve: boolean) => Promise<void>;
  onOpenDocument: (path: string, documentId?: string | null) => void;
  onOpenSource: (source: SourceItem) => void;
}

function linkCitationsInMarkdown(content: string): string {
  return content.replace(
    /\[Source\s+(\d+)([^\]]*)\]/gi,
    (match, num: string) => `[${match}](folio-cite:${num})`,
  );
}

const SUGGESTIONS = [
  "Summarize the key ideas from my indexed documents",
  "List the files in my workspace",
  "Explain the difference between a mutex and a semaphore",
];

export function ChatView({
  thread,
  sending,
  pendingApproval,
  error,
  onSend,
  onDecideApproval,
  onOpenDocument,
  onOpenSource,
}: ChatViewProps) {
  const [draft, setDraft] = useState("");
  const endRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const messages: Message[] = thread?.messages ?? [];

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length, sending, pendingApproval?.id]);

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed || sending) return;
    setDraft("");
    if (textareaRef.current) {
      textareaRef.current.style.height = "auto";
    }
    onSend(trimmed);
  };

  return (
    <div className="flex h-full flex-col bg-[var(--color-surface)]">
      {/* Scrollable conversation canvas */}
      <div className="flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-[780px] px-8 pt-10 pb-12">
          {messages.length === 0 ? (
            <div className="flex min-h-[55vh] flex-col items-center justify-center text-center">
              <div className="mb-4 inline-flex h-11 w-11 items-center justify-center rounded-xl bg-[var(--color-primary-btn)] text-[18px] font-semibold text-white">
                F
              </div>
              <h1 className="text-[22px] font-semibold tracking-tight text-[var(--color-ink)]">
                Ask anything about your documents
              </h1>
              <p className="mt-2 max-w-md text-[14.5px] leading-relaxed text-[var(--color-ink-muted)]">
                Folio searches your local library, cites exact pages and excerpts, and can edit PDFs and documents with your approval.
              </p>

              <div className="mt-7 flex flex-wrap justify-center gap-2">
                {SUGGESTIONS.map((prompt) => (
                  <button
                    key={prompt}
                    type="button"
                    onClick={() => onSend(prompt)}
                    className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13px] text-[var(--color-ink-secondary)] transition-colors hover:bg-[var(--color-surface-container)]"
                  >
                    {prompt}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="space-y-8">
              {messages.map((msg) =>
                msg.role === "user" ? (
                  <div
                    key={msg.id}
                    className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] px-5 py-3.5 text-[15px] leading-relaxed text-[var(--color-ink)]"
                  >
                    {msg.content}
                  </div>
                ) : (
                  <article key={msg.id} className="px-1">
                    <div className="folio-prose overflow-x-auto">
                      <ReactMarkdown
                        remarkPlugins={[remarkGfm, remarkMath]}
                        rehypePlugins={[rehypeKatex]}
                        components={{
                          a: ({ href, children }) => {
                            if (href?.startsWith("folio-cite:")) {
                              const num = Number(href.slice("folio-cite:".length));
                              const source = msg.sources?.[num - 1];
                              return (
                                <button
                                  type="button"
                                  onClick={() => {
                                    if (source) {
                                      onOpenSource(source);
                                    } else if (msg.sources && msg.sources.length > 0) {
                                      onOpenSource(msg.sources[0]);
                                    }
                                  }}
                                  className="mx-0.5 inline-flex items-center rounded border border-[var(--color-primary)]/30 bg-[var(--color-secondary-container)] px-1.5 py-0.5 align-baseline font-mono text-[11.5px] font-medium text-[var(--color-primary)] transition-colors hover:bg-[var(--color-secondary-container)]/70"
                                  title={
                                    source
                                      ? `Open ${source.file_name}${source.section_label ? ` ? ${source.section_label}` : ""}`
                                      : "Open cited source"
                                  }
                                >
                                  {children}
                                </button>
                              );
                            }
                            return (
                              <a href={href} target="_blank" rel="noreferrer">
                                {children}
                              </a>
                            );
                          },
                        }}
                      >
                        {linkCitationsInMarkdown(msg.content)}
                      </ReactMarkdown>
                    </div>
                    {msg.touchedPaths && msg.touchedPaths.length > 0 && (
                      <div className="mt-3 flex flex-wrap items-center gap-2">
                        {msg.touchedPaths.map((p) => (
                          <button
                            key={p}
                            type="button"
                            onClick={() => onOpenDocument(p, null)}
                            className="inline-flex items-center gap-1.5 rounded-md border border-[#b8cec0] bg-[var(--color-secondary-container)]/70 px-2.5 py-1 font-mono text-[12px] font-medium text-[var(--color-primary)] transition-colors hover:bg-[var(--color-secondary-container)]"
                          >
                            <FileText className="h-3.5 w-3.5" />
                            <span>{p}</span>
                          </button>
                        ))}
                      </div>
                    )}
                    {msg.budgetWarning && (
                      <div className="mt-2 rounded-lg border border-[#f0d8c0] bg-[#fff7ee] px-3 py-2 text-[12px] text-[#7a4a18]">
                        {msg.budgetWarning}
                      </div>
                    )}
                    {msg.usage && (
                      <div className="mt-2 flex items-center gap-2 font-mono text-[10.5px] text-[var(--color-ink-muted)]">
                        {msg.usage.cached && (
                          <span className="rounded bg-[var(--color-secondary-container)] px-1.5 py-0.5 text-[var(--color-primary)]">
                            cached
                          </span>
                        )}
                        <span>
                          {msg.usage.inputTokens} in / {msg.usage.outputTokens} out tokens
                        </span>
                      </div>
                    )}
                    {msg.sources && msg.sources.length > 0 && (
                      <SourceRow sources={msg.sources} onOpenDocument={onOpenSource} />
                    )}
                  </article>
                ),
              )}

              {pendingApproval && (
                <ApprovalCard approval={pendingApproval} onDecide={onDecideApproval} />
              )}

              {sending && !pendingApproval && (
                <div className="flex items-center gap-2.5 px-1 text-[14px] text-[var(--color-ink-muted)]">
                  <Loader2 className="h-4 w-4 animate-spin text-[var(--color-primary)]" />
                  Working on your request…
                </div>
              )}

              {error && (
                <div className="rounded-lg border border-[#f2c8c8] bg-[var(--color-error-container)] px-4 py-3 text-[13.5px] text-[var(--color-error)]">
                  {error}
                </div>
              )}

              <div ref={endRef} />
            </div>
          )}
        </div>
      </div>

      {/* Bottom composer */}
      <div className="border-t border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-8 py-4">
        <div className="mx-auto flex w-full max-w-[780px] items-end gap-2.5 rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-2 shadow-[0_1px_2px_rgba(0,0,0,0.03)] focus-within:border-[#9eb4a6]">
          <textarea
            ref={textareaRef}
            rows={1}
            value={draft}
            onChange={(e) => {
              setDraft(e.target.value);
              e.target.style.height = "auto";
              e.target.style.height = `${Math.min(e.target.scrollHeight, 160)}px`;
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                submit();
              }
            }}
            placeholder="Ask a question, or ask Folio to edit PDFs & documents…"
            className="max-h-40 flex-1 resize-none bg-transparent px-2.5 py-2 text-[14.5px] leading-relaxed text-[var(--color-ink)] placeholder:text-[#8b908c] focus:outline-none"
          />
          <button
            type="button"
            disabled={!draft.trim() || sending}
            onClick={submit}
            className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 text-[13.5px] font-medium text-white transition-colors hover:bg-[var(--color-primary-btn-hover)] disabled:cursor-not-allowed disabled:opacity-45"
          >
            <span>Send</span>
            <ArrowUp className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
