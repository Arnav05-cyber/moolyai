export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function pickFolderNative(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const selected = await open({
    directory: true,
    multiple: false,
    title: "Select folder for Folio to watch",
  });
  return typeof selected === "string" ? selected : null;
}

export function normalizeOsPath(path: string): string {
  // Windows Explorer treats `/` as a CLI switch and falls back to Documents if given `C:/assistant`.
  if (typeof navigator !== "undefined" && /win/i.test(navigator.userAgent)) {
    return path.replace(/^\\\\\?\\/, "").replace(/\//g, "\\");
  }
  return path;
}

export async function openFolderNative(path: string): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    const { openPath } = await import("@tauri-apps/plugin-opener");
    await openPath(normalizeOsPath(path));
    return true;
  } catch {
    return false;
  }
}
