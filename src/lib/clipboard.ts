import { readText, writeText } from '@tauri-apps/plugin-clipboard-manager';

/** How long sensitive text, such as a mnemonic, stays on the clipboard after it's copied. */
export const SENSITIVE_CLIPBOARD_TIMEOUT_MS = 60_000;

let pendingClear: ReturnType<typeof setTimeout> | null = null;

/**
 * Copies sensitive text and clears it from the clipboard after a while, unless something else has
 * been copied since. The timer outlives the page that copied it, so leaving the page doesn't leave
 * the text behind. Clipboard history and sync may already have a copy, which this can't remove.
 */
export async function copySensitiveText(
  text: string,
  timeoutMs = SENSITIVE_CLIPBOARD_TIMEOUT_MS,
): Promise<void> {
  await writeText(text);

  if (pendingClear !== null) clearTimeout(pendingClear);

  pendingClear = setTimeout(() => {
    pendingClear = null;

    readText()
      .then((current) => {
        if (current === text) return writeText('');
      })
      .catch(() => undefined);
  }, timeoutMs);
}
