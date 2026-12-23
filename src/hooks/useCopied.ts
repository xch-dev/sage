import { announce } from '@/components/Announcer';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { t } from '@lingui/core/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { useRef, useState } from 'react';

const COPIED_MS = 2000;

/**
 * Copies `text`, with `copied` saying so for a moment once that has worked. It stops saying so when
 * `text` changes, since the new text isn't what was copied.
 */
export function useCopied(
  text: string,
  copyText: (text: string) => Promise<void> = writeText,
) {
  const { addError } = useErrors();
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);

  const copy = async () => {
    clearTimeout(timer.current);
    try {
      await copyText(text);
    } catch (error) {
      setCopiedText(null);
      addError(toCustomError(error));
      return;
    }
    setCopiedText(text);
    announce(t`Copied`);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopiedText(null), COPIED_MS);
  };

  return { copied: copiedText === text, copy };
}
