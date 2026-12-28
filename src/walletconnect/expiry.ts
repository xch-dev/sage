import { hasOfferExpired } from '@/lib/expiration';
import { WalletConnectError } from './errors';

// The methods whose params can set when the offer they make expires, as
// `expiresAt` in seconds since the Unix epoch.
const EXPIRING_METHODS: ReadonlySet<string> = new Set([
  'chia_createOffer',
  'chia_createPartialOffer',
]);

/**
 * The error for a request whose offer expired before it could be made, such
 * as while it waited behind another prompt or while the user approved it.
 */
export function expiredOfferError() {
  return new WalletConnectError(
    'The offer expired before it was approved',
    'expired',
  );
}

/**
 * Throws if an offer that expires at `expiresAt` has already expired. The
 * params schema doesn't check this, since a request that's valid when it
 * arrives can expire while it waits to be approved.
 */
export function assertNotExpired(expiresAt: number | undefined) {
  if (isExpired(expiresAt)) {
    throw expiredOfferError();
  }
}

function isExpired(expiresAt: unknown) {
  return typeof expiresAt === 'number' && hasOfferExpired(expiresAt);
}

/**
 * Whether a request would make an offer that has already expired. Requests for
 * other methods, and offers without an expiry, never expire.
 */
export function isExpiredRequest(method: string, params: unknown) {
  if (!EXPIRING_METHODS.has(method)) return false;

  const expiresAt =
    typeof params === 'object' && params !== null && 'expiresAt' in params
      ? params.expiresAt
      : undefined;

  return isExpired(expiresAt);
}
