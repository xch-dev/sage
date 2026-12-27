/** A prompt that Sage's main window shows, or the apps' own approval window. */
export type Turn =
  { kind: 'walletconnect' | 'agent'; id: string } | { kind: 'app' };

export interface WaitingPrompts {
  /** The first WalletConnect prompt in the queue. */
  walletconnect: string | null;
  /** Whether the open app has a request that its window could show now. */
  app: boolean;
  /** The first agent request in the queue. */
  agent: string | null;
}

function isWaiting(turn: Turn, waiting: WaitingPrompts): boolean {
  return turn.kind === 'app' ? waiting.app : waiting[turn.kind] === turn.id;
}

/**
 * Whose turn it is, so that prompts never cover each other. The one that's
 * showing stays until it's answered. Agents go last.
 */
export function nextTurn(
  current: Turn | null,
  waiting: WaitingPrompts,
): Turn | null {
  if (current && isWaiting(current, waiting)) return current;
  if (waiting.walletconnect !== null) {
    return { kind: 'walletconnect', id: waiting.walletconnect };
  }
  if (waiting.app) return { kind: 'app' };
  if (waiting.agent !== null) return { kind: 'agent', id: waiting.agent };
  return null;
}
