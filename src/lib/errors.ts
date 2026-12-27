import type { CustomError } from '@/contexts/ErrorContext';
import { t } from '@lingui/core/macro';

/** The value if it has any visible text. */
function text(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value : null;
}

// Tauri IPC rejects with a plain string (e.g. a missing-permission error)
// instead of the usual { kind, reason } shape when the command itself is
// unreachable, and other code throws an `Error`, so callers can't assume `e`
// is already a CustomError. The result always has a reason to show.
export function toCustomError(e: unknown): CustomError {
  const error: Partial<CustomError> & { message?: unknown } =
    typeof e === 'object' && e !== null ? e : {};

  if (error.kind && text(error.reason)) {
    return e as CustomError;
  }

  return {
    ...error,
    kind: error.kind ?? 'internal',
    reason:
      text(error.reason) ??
      text(error.message) ??
      text(e) ??
      t`Something went wrong, but no details were given.`,
  };
}

/** Which database failed to migrate: the wallet's own, or the one shared by
 *  the wallets on its network, which holds the address book and handle
 *  mappings. Each needs a different database deleted to fix it. */
export type DatabaseMigration = 'wallet' | 'shared';

/** The database that failed to migrate, if that's why the request failed. */
export function databaseMigration(e: unknown): DatabaseMigration | null {
  if (typeof e !== 'object' || e === null || !('kind' in e)) {
    return null;
  }

  switch (e.kind) {
    case 'database_migration':
      return 'wallet';
    case 'shared_database_migration':
      return 'shared';
    default:
      return null;
  }
}
