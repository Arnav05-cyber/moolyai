import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";

interface DeleteDocumentModalProps {
  open: boolean;
  fileName: string;
  filePath: string;
  busy?: boolean;
  onCancel: () => void;
  onConfirm: (deleteFileFromDisk: boolean) => void;
}

export function DeleteDocumentModal({
  open,
  fileName,
  filePath,
  busy = false,
  onCancel,
  onConfirm,
}: DeleteDocumentModalProps) {
  const [deleteFile, setDeleteFile] = useState(false);

  useEffect(() => {
    if (open) setDeleteFile(false);
  }, [open]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/25 p-4 backdrop-blur-[1px]"
      onClick={onCancel}
    >
      <div
        className="w-full max-w-md rounded-xl border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] p-6 shadow-lg"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start gap-3">
          <span className="mt-0.5 inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-error-container)] text-[var(--color-error)]">
            <Trash2 className="h-4 w-4" />
          </span>
          <div className="min-w-0">
            <h3 className="text-[16px] font-semibold text-[var(--color-ink)]">
              Remove document from database?
            </h3>
            <p className="mt-1 truncate text-[13.5px] font-medium text-[var(--color-ink)]">
              {fileName}
            </p>
            <p className="mt-0.5 truncate font-mono text-[11px] text-[var(--color-ink-muted)]">
              {filePath}
            </p>
          </div>
        </div>

        <p className="mt-3.5 text-[13.5px] leading-relaxed text-[var(--color-ink-muted)]">
          This permanently deletes the document path, all extracted chunks, all vector embeddings, and any orphaned entries in the embedding cache.
        </p>

        <label className="mt-4 flex cursor-pointer items-center gap-2.5 rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface)] px-3.5 py-2.5 text-[13px] text-[var(--color-ink)]">
          <input
            type="checkbox"
            checked={deleteFile}
            onChange={(e) => setDeleteFile(e.target.checked)}
            className="h-4 w-4 accent-[var(--color-error)]"
          />
          <span>Also permanently delete the file from disk</span>
        </label>

        <div className="mt-5 flex items-center justify-end gap-2.5">
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="rounded-lg border border-[var(--color-outline-variant)] bg-[var(--color-surface-bright)] px-3.5 py-2 text-[13.5px] font-medium text-[var(--color-ink)] hover:bg-[var(--color-surface-container)] disabled:opacity-50"
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => onConfirm(deleteFile)}
            className="rounded-lg bg-[var(--color-error)] px-3.5 py-2 text-[13.5px] font-medium text-white transition-colors hover:bg-[#9c1616] disabled:opacity-50"
          >
            {busy ? "Deleting…" : deleteFile ? "Delete DB + file" : "Remove from DB"}
          </button>
        </div>
      </div>
    </div>
  );
}
