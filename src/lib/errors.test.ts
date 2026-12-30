import { i18n } from '@lingui/core';
import { msg } from '@lingui/core/macro';
import { describe, expect, it } from 'vitest';
import { databaseMigration, toCustomError } from './errors';

it('handles blank startup errors before locale activation and translates later errors', () => {
  expect(i18n.locale).toBeFalsy();
  expect(toCustomError(new Error()).reason).toBe(
    'Something went wrong, but no details were given.',
  );

  const fallback = msg`Something went wrong, but no details were given.`;
  i18n.loadAndActivate({
    locale: 'de-DE',
    messages: { [fallback.id]: 'Keine Details verfügbar.' },
  });
  expect(toCustomError(null).reason).toBe('Keine Details verfügbar.');
});

describe('databaseMigration', () => {
  it('tells which database failed to migrate', () => {
    expect(databaseMigration({ kind: 'database_migration', reason: '' })).toBe(
      'wallet',
    );
    expect(
      databaseMigration({ kind: 'shared_database_migration', reason: '' }),
    ).toBe('shared');
  });

  it('is null for other errors', () => {
    expect(databaseMigration({ kind: 'internal', reason: '' })).toBeNull();
    expect(databaseMigration('not an object')).toBeNull();
    expect(databaseMigration(null)).toBeNull();
  });
});
