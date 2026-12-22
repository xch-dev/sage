import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { useState } from 'react';

/** Copies text, and says so for a moment once that has worked. `copy` gives whether it did. */
export function useCopied() {
  const { addError } = useErrors();
  const [copied, setCopied] = useState(false);

  const copy = async (text: string) => {
    try {
      await writeText(text);
    } catch (error) {
      addError(toCustomError(error));
      return false;
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
    return true;
  };

  return { copied, copy };
}
