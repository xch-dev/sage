import { useCallback, useEffect, useState } from 'react';

/** The window can open under the user's pointer, so approving takes a moment. */
const APPROVE_DELAY_MS = 1000;

/**
 * Whether the user has had the chance to read one approval. It starts over for
 * each approval, including one that replaces another in the same window.
 */
export function useApproveGuard(id: string | null) {
  // The approvals that were shown for long enough, and read to the end.
  const [shown, setShown] = useState<string | null>(null);
  const [read, setRead] = useState<string | null>(null);

  useEffect(() => {
    if (id === null) return;

    let delay: number | undefined;
    const restart = () => {
      window.clearTimeout(delay);
      setShown(null);
      delay = window.setTimeout(() => setShown(id), APPROVE_DELAY_MS);
    };
    restart();
    // Sage hides this window while another dialog covers it, then shows it again.
    document.addEventListener('visibilitychange', restart);
    return () => {
      window.clearTimeout(delay);
      document.removeEventListener('visibilitychange', restart);
    };
  }, [id]);

  const onScrollEndChange = useCallback(
    (reached: boolean) => {
      // Scrolling back up to check something doesn't undo it.
      if (reached) setRead(id);
    },
    [id],
  );

  const readToEnd = id !== null && read === id;
  return {
    readToEnd,
    canApprove: readToEnd && shown === id,
    onScrollEndChange,
  };
}
