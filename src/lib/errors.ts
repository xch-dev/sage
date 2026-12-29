import type { CustomError } from '@/contexts/ErrorContext';
import { i18n } from '@lingui/core';
import { msg } from '@lingui/core/macro';

// Initialization can fail before the first catalog loads. Lingui can't translate
// yet, and production builds may omit the source text from the descriptor.
function missingDetails(): string {
  const fallback = 'Something went wrong, but no details were given.';
  if (!i18n.locale) return fallback;

  const descriptor = msg`Something went wrong, but no details were given.`;
  return i18n._({ ...descriptor, message: fallback });
}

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
      text(error.reason) ?? text(error.message) ?? text(e) ?? missingDetails(),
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
