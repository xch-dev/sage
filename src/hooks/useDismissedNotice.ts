import { useLocalStorage } from 'usehooks-ts';

/**
 * Whether the user dismissed what a notice says about a vault, and a way to do so. Only the last one
 * is remembered for each vault, since there's nothing to show about anything before it.
 */
export function useDismissedNotice(
  notice: 'failed' | 'stopped',
  vaultId: string,
  id: string | null,
): [isDismissed: boolean, dismiss: () => void] {
  const [dismissed, setDismissed] = useLocalStorage<
    Partial<Record<string, string>>
  >('dismissedVaultNotices', {});
  const key = `${notice} ${vaultId}`;

  return [
    id !== null && dismissed[key] === id,
    () => {
      if (id !== null) {
        setDismissed((dismissed) => ({ ...dismissed, [key]: id }));
      }
    },
  ];
}
