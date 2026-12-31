import { commands } from '@/bindings';
import { useApps } from '@/contexts/AppsContext';
import { nextTurn, type Turn } from '@/lib/approvalTurns';
import { platform } from '@tauri-apps/plugin-os';
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

const APP_APPROVAL_ID = 'bridge-approval';
const RETRY_MS = 1000;

type DialogKind = 'walletconnect' | 'agent' | 'link';

interface PromptTurnContextValue {
  /** The dialog that the main window may show now. */
  shown: Turn | null;
  setWaiting: (kind: DialogKind, id: string | null) => void;
}

const PromptTurnContext = createContext<PromptTurnContextValue | null>(null);

function hasApps() {
  const os = platform();
  return os !== 'android' && os !== 'ios';
}

/** Lets one prompt show at a time, among WalletConnect's, apps', agents' and links'. */
export function PromptTurnProvider({ children }: { children: ReactNode }) {
  const { runtimes } = useApps();
  const app = runtimes.some(
    (runtime) =>
      runtime.app.common.identity.id === APP_APPROVAL_ID &&
      runtime.visibility === 'Visible',
  );

  const [prompts, setPrompts] = useState<Record<DialogKind, string | null>>({
    walletconnect: null,
    agent: null,
    link: null,
  });
  const setWaiting = useCallback(
    (kind: DialogKind, id: string | null) =>
      setPrompts((prompts) =>
        prompts[kind] === id ? prompts : { ...prompts, [kind]: id },
      ),
    [],
  );

  const [turn, setTurn] = useState<Turn | null>(null);
  const next = nextTurn(turn, { ...prompts, app });
  if (next !== turn) setTurn(next);

  // Apps are drawn above the page, so they're hidden before a dialog opens.
  const covers = next !== null && next.kind !== 'app';
  const [covered, setCovered] = useState(false);
  if (covered && !covers) setCovered(false);
  const change = useRef(Promise.resolve());
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let retry: number | undefined;

    // One after the other, so that an earlier change can't undo a later one.
    change.current = change.current
      .then(async () => {
        if (hasApps()) await commands.appsSetCovered(covers);
      })
      .then(() => {
        if (!cancelled) setCovered(covers);
      })
      .catch((error) => {
        console.error('Failed to hide or show apps:', error);
        // An app could cover a dialog, so none opens until apps are hidden.
        if (cancelled) return;
        retry = window.setTimeout(
          () => setAttempt((attempt) => attempt + 1),
          RETRY_MS,
        );
      });

    return () => {
      cancelled = true;
      window.clearTimeout(retry);
    };
  }, [covers, attempt]);

  const value = useMemo(
    () => ({ shown: covers && covered ? next : null, setWaiting }),
    [covers, covered, next, setWaiting],
  );

  return (
    <PromptTurnContext.Provider value={value}>
      {children}
    </PromptTurnContext.Provider>
  );
}

/** Asks for a turn for the dialog `id`, and returns whether to show it now. */
export function usePromptTurn(kind: DialogKind, id: string | null): boolean {
  const context = useContext(PromptTurnContext);
  const setWaiting = context?.setWaiting;

  useEffect(() => {
    setWaiting?.(kind, id);
    return () => setWaiting?.(kind, null);
  }, [setWaiting, kind, id]);

  if (id === null) return false;
  if (!context) return true;

  const { shown } = context;
  return shown !== null && shown.kind === kind && shown.id === id;
}
