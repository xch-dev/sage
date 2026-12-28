/**
 * An error with a machine-readable code, which is passed to the site in the
 * data of the JSON-RPC error response, as `{"code": ...}`, so that it doesn't
 * have to parse the message.
 */
export class WalletConnectError extends Error {
  constructor(
    message: string,
    readonly code: string,
  ) {
    super(message);
    this.name = 'WalletConnectError';
  }
}

/**
 * The JSON-RPC error to send a site for a request that failed. A
 * `WalletConnectError`'s code, or the recipients that couldn't be used (such
 * as a handle which changed hands), are
 * passed on as JSON in `data`, so the site doesn't have to parse the message.
 */
export function requestError(error: unknown): {
  code: number;
  message: string;
  data?: string;
} {
  const message =
    error instanceof Error
      ? error.message
      : typeof error === 'object' && error !== null && 'reason' in error
        ? (error.reason as string)
        : 'Request failed';

  const recipients =
    typeof error === 'object' &&
    error !== null &&
    'recipients' in error &&
    Array.isArray(error.recipients)
      ? error.recipients
      : null;

  return {
    code: 4001,
    message,
    ...(error instanceof WalletConnectError
      ? { data: JSON.stringify({ code: error.code }) }
      : recipients
        ? { data: JSON.stringify({ recipients }) }
        : {}),
  };
}
