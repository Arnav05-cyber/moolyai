import { useState } from "react";
import { PanelRightOpen } from "lucide-react";
import type { SourceItem } from "../api/types";

function formatShortLocation(source: SourceItem): string {
  if (!source.section_label) return source.file_name;
  const pageMatch = source.section_label.match(/^Page\s+(\d+)$/i);
  if (pageMatch) return `${source.file_name} · p. ${pageMatch[1]}`;
  return `${source.file_name} · ${source.section_label}`;
}

function formatExcerptHeader(source: SourceItem): string {
  const parts = [source.file_name];
  if (source.section_label) parts.push(source.section_label);
  if (source.heading) parts.push(source.heading);
  return parts.join(" · ");
}

interface SourceRowProps {
  sources: SourceItem[];
  onOpenDocument?: (fileName: string, documentId: string) => void;
}

export function SourceRow({ sources, onOpenDocument }: SourceRowProps) {
  const [selectedIndex, setSelectedIndex] = useState<number | null>(null);

  if (sources.length === 0) return null;

  const activeSource = selectedIndex !== null ? sources[selectedIndex] : null;

  return (
    <div className="mt-4 space-y-2.5">
      <div className="flex flex-wrap items-center gap-2">
        <span className="mr-0.5 text-[12.5px] font-medium text-[var(--color-ink-muted)]">
          Sources
        </span>
        {sources.map((src, idx) => {
          const isSelected = selectedIndex === idx;
          return (
            <button
              key={`${src.document_id}-${src.chunk_index}-${idx}`}
              type="button"
              onClick={() => setSelectedIndex(isSelected ? null : idx)}
              className={`rounded-md border px-2.5 py-1 font-mono text-[12px] transition-colors ${
                isSelected
                  ? "border-[var(--color-primary)]/40 bg-[var(--color-secondary-container)] font-medium text-[var(--color-primary)]"
                  : "border-[var(--color-outline-variant)] bg-[var(--color-surface-container)] text-[var(--color-ink-secondary)] hover:bg-[var(--color-surface-hover)]"
              }`}
            >
              {formatShortLocation(src)}
            </button>
          );
        })}
      </div>

      {activeSource && (
        <div className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-4 py-3 text-[13.5px] leading-relaxed shadow-[0_1px_2px_rgba(0,0,0,0.03)]">
          <div className="mb-1.5 flex items-center justify-between gap-2">
            <span className="font-mono text-[12px] font-medium text-[var(--color-primary)]">
              {formatExcerptHeader(activeSource)}
            </span>
            <div className="flex items-center gap-3">
              {activeSource.similarity !== null && (
                <span className="font-mono text-[11.5px] text-[var(--color-ink-muted)]">
                  match {(activeSource.similarity * 100).toFixed(0)}%
                </span>
              )}
              {onOpenDocument && (
                <button
                  type="button"
                  onClick={() =>
                    onOpenDocument(activeSource.file_name, activeSource.document_id)
                  }
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11.5px] font-medium text-[var(--color-primary)] hover:bg-[var(--color-secondary-container)]"
                >
                  <PanelRightOpen className="h-3 w-3" />
                  Open
                </button>
              )}
            </div>
          </div>
          <p className="whitespace-pre-wrap text-[13.5px] text-[var(--color-ink-secondary)]">
            "{activeSource.content.trim()}"
          </p>
        </div>
      )}
    </div>
  );
}
