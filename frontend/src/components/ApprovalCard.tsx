import { useState } from "react";
import { AlertTriangle, Check, FileEdit, X } from "lucide-react";
import type { PendingApproval } from "../api/types";

interface ApprovalCardProps {
  approval: PendingApproval;
  onDecide: (approvalId: string, approve: boolean) => Promise<void>;
}

export function ApprovalCard({ approval, onDecide }: ApprovalCardProps) {
  const [busy, setBusy] = useState(false);

  const decide = async (approve: boolean) => {
    setBusy(true);
    try {
      await onDecide(approval.id, approve);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-5 shadow-[0_2px_8px_rgba(0,0,0,0.08)]">
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-start gap-2.5">
          <span
            className={`mt-0.5 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg ${
              approval.is_destructive
                ? "bg-[var(--color-error-container)] text-[var(--color-error)]"
                : "bg-[var(--color-secondary-container)] text-[var(--color-primary)]"
            }`}
          >
            {approval.is_destructive ? (
              <AlertTriangle className="h-4 w-4" />
            ) : (
              <FileEdit className="h-4 w-4" />
            )}
          </span>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-[14.5px] font-semibold text-[var(--color-ink)]">
                Approval required
              </h3>
              <span className="rounded bg-[var(--color-surface-container)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--color-secondary)]">
                {approval.tool}
              </span>
            </div>
            <p className="mt-1 text-[13.5px] text-[var(--color-ink-secondary)]">{approval.summary}</p>
            {approval.targets.length > 0 && (
              <p className="mt-1 font-mono text-[11.5px] text-[var(--color-ink-muted)]">
                {approval.targets.join(" · ")}
              </p>
            )}
          </div>
        </div>
      </div>

      {approval.preview && (
        <pre className="mt-3.5 max-h-60 overflow-auto rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-code)] p-3 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-[var(--color-ink-secondary)]">
          {approval.preview}
        </pre>
      )}

      <div className="mt-4 flex items-center justify-end gap-2.5">
        <button
          type="button"
          disabled={busy}
          onClick={() => void decide(false)}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-1.5 text-[13px] font-medium text-[var(--color-ink)] transition-colors hover:bg-[var(--color-surface-container)] disabled:opacity-50"
        >
          <X className="h-3.5 w-3.5" />
          Reject
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={() => void decide(true)}
          className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-primary-btn)] px-3.5 py-1.5 text-[13px] font-medium text-white transition-colors hover:bg-[var(--color-primary-btn-hover)] disabled:opacity-50"
        >
          <Check className="h-3.5 w-3.5" />
          {busy ? "Applying…" : "Approve"}
        </button>
      </div>
    </div>
  );
}
