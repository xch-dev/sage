import { commands, events, VaultInfo } from '@/bindings';
import { useWallet, WalletContext } from '@/contexts/WalletContext';
import { canUseVault } from '@/lib/vaults';
import {
  createContext,
  PropsWithChildren,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

interface VaultContextType {
  /** What the open vault is doing, or `null` if it isn't known yet or the wallet isn't a vault. */
  vault: VaultInfo | null;
  /** Looks again, such as after doing something to the vault. */
  refreshVault: () => Promise<void>;
}

const VaultContext = createContext<VaultContextType>({
  vault: null,
  refreshVault: async () => undefined,
});

/** Blocks and the recovery wait go by without an event. */
const REFRESH_INTERVAL = 10_000;

/** Keeps track of the open vault. What it's doing decides whether it can send, which is why this has
 *  to be inside of `WalletProvider`. */
export function VaultProvider({ children }: PropsWithChildren) {
  const walletContext = useWallet();
  const { wallet, isVault } = walletContext;
  const fingerprint = isVault && wallet ? wallet.fingerprint : null;
  const [loaded, setLoaded] = useState<{
    fingerprint: number;
    vault: VaultInfo;
  } | null>(null);

  const latest = useRef(0);
  const active = useRef(fingerprint);
  const refreshVault = useCallback(async () => {
    if (fingerprint === null || active.current !== fingerprint) return;
    const request = ++latest.current;
    try {
      const { vault } = await commands.getVault({});
      // An older active reply must not clear a newer recovery warning or stop polling.
      if (request === latest.current) setLoaded({ fingerprint, vault });
    } catch (error) {
      // Another wallet may have been opened in the meantime.
      console.error('Failed to load the vault', error);
    }
  }, [fingerprint]);

  const vault =
    fingerprint !== null && loaded?.fingerprint === fingerprint
      ? loaded.vault
      : null;
  const isBusy = Boolean(vault?.operation ?? vault?.recovery);

  useEffect(() => {
    if (fingerprint === null) return;
    active.current = fingerprint;
    void refreshVault();

    const unlisten = events.syncEvent.listen((event) => {
      switch (event.payload.type) {
        case 'vault':
        case 'coin_state':
        case 'subscribed':
          void refreshVault();
      }
    });

    return () => {
      active.current = null;
      latest.current++;
      unlisten.then((stop) => stop());
    };
  }, [fingerprint, refreshVault]);

  useEffect(() => {
    if (!isBusy) return;
    const interval = setInterval(() => void refreshVault(), REFRESH_INTERVAL);
    return () => clearInterval(interval);
  }, [isBusy, refreshVault]);

  const vaultContext = useMemo(
    () => ({ vault, refreshVault }),
    [vault, refreshVault],
  );
  const isDisabled = vault && !canUseVault(vault);

  return (
    <VaultContext.Provider value={vaultContext}>
      <WalletContext.Provider
        value={
          isDisabled === null
            ? walletContext
            : {
                ...walletContext,
                isReadOnly: isDisabled,
                isTransactionDisabled: isDisabled,
              }
        }
      >
        {children}
      </WalletContext.Provider>
    </VaultContext.Provider>
  );
}

export const useVault = () => useContext(VaultContext);
