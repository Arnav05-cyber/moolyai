import type { DocumentStatus } from "../api/types";

interface StatusBadgeProps {
  status: DocumentStatus;
  lastError: string | null;
  onRetry: () => void;
}

export function StatusBadge({ status, lastError, onRetry }: StatusBadgeProps) {
  if (status === "indexed") {
    return (
      <span className="text-[13.5px] font-medium text-[var(--color-primary)]">
        Indexed
      </span>
    );
  }

  if (status === "processing") {
    return (
      <div className="flex items-center gap-3">
        <span className="text-[13.5px] text-[var(--color-ink-muted)]">Processing</span>
        <div className="relative h-1.5 w-28 overflow-hidden rounded-full bg-[var(--color-surface-active)]">
          <div className="folio-progress-bar h-full w-1/2 rounded-full bg-[var(--color-primary)]" />
        </div>
      </div>
    );
  }

  const shortReason =
    lastError && lastError.length > 42
      ? `${lastError.slice(0, 40).trimEnd()}…`
      : lastError || "Extraction failed";

  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[13.5px]">
      <span className="font-medium text-[var(--color-error)]" title={lastError ?? undefined}>
        Failed · {shortReason}
      </span>
      <button
        type="button"
        onClick={onRetry}
        className="font-medium text-[var(--color-ink)] underline decoration-[#9da19e] underline-offset-2 hover:text-[var(--color-primary)] hover:decoration-[var(--color-primary)]"
      >
        Retry
      </button>
    </div>
  );
}
