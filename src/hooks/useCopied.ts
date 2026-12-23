import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { useRef, useState } from 'react';

const COPIED_MS = 2000;

/** Copies text, with `copied` saying so for a moment once that has worked. */
export function useCopied(
  copyText: (text: string) => Promise<void> = writeText,
) {
  const { addError } = useErrors();
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);

  const copy = async (text: string) => {
    try {
      await copyText(text);
    } catch (error) {
      addError(toCustomError(error));
      return;
    }
    setCopied(true);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), COPIED_MS);
  };

  return { copied, copy };
}
