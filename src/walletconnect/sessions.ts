import { SessionTypes } from '@walletconnect/types';

/**
 * How many requests needing approval one session can have waiting at once.
 * More are refused without a prompt, so a site can't flood the user with
 * prompts in the hope that one is approved by mistake.
 */
export const MAX_PENDING_REQUESTS_PER_SESSION = 3;

/** The JSON-RPC error a site gets when the user rejects its request. */
export const USER_REJECTED_ERROR = {
  code: 4001,
  message: 'User rejected the request',
};

/** WalletConnect's reason for a session proposal the user rejected. */
export const USER_REJECTED_PROPOSAL = {
  code: 5000,
  message: 'User rejected.',
};

/**
 * The JSON-RPC error a site gets when its session belongs to a wallet or
 * network other than the active one. The code is EIP-1193's "Unauthorized",
 * and the data carries a machine-readable code like `WalletConnectError`'s.
 */
export const WRONG_WALLET_ERROR = {
  code: 4100,
  message:
    'This session is for a wallet or network which is not active in Sage',
  data: JSON.stringify({ code: 'wrong_wallet' }),
};

/**
 * The JSON-RPC error a site gets when it already has too many prompts open.
 * The code is EIP-1474's "Limit exceeded".
 */
export const TOO_MANY_PENDING_REQUESTS_ERROR = {
  code: -32005,
  message: `This site already has ${MAX_PENDING_REQUESTS_PER_SESSION} requests waiting for approval`,
  data: JSON.stringify({ code: 'too_many_pending_requests' }),
};

/** The CAIP-10 account Sage approves sessions for. */
export function walletAccount(networkKind: string, fingerprint: number) {
  return `chia:${networkKind}:${fingerprint}`;
}

/**
 * Whether a session was approved for an account, from `walletAccount`.
 * Sessions are approved for one account, so a dApp connected to one wallet
 * can't read or sign with another one the user switches to.
 */
export function isSessionForAccount(
  session: Pick<SessionTypes.Struct, 'namespaces'> | undefined,
  account: string,
) {
  return session?.namespaces.chia?.accounts.includes(account) ?? false;
}

/** Whether a session may queue another request needing approval. */
export function canQueueRequest(
  pending: readonly { topic: string }[],
  topic: string,
) {
  return (
    pending.filter((request) => request.topic === topic).length <
    MAX_PENDING_REQUESTS_PER_SESSION
  );
}
