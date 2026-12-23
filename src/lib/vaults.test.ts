import { i18n } from '@lingui/core';
import { expect, it } from 'vitest';
import {
  cleanVaultQuery,
  formatWait,
  HOUR,
  parseWait,
  recognizeVaultQuery,
} from './vaults';

i18n.loadAndActivate({ locale: 'en', messages: {} });

const words = (count: number) =>
  Array.from({ length: count }, () => 'word').join(' ');

it('shows how long a recovery takes', () => {
  expect(formatWait(12 * HOUR)).toBe('12 hours');
  expect(formatWait(HOUR)).toBe('1 hour');
  expect(formatWait(90 * 60)).toBe('1 h 30 min');
  // It isn't over early.
  expect(formatWait(61)).toBe('2 minutes');
});

it('only accepts a recovery wait of at least an hour', () => {
  expect(parseWait('12')).toBe(12 * HOUR);
  expect(parseWait('1.5')).toBe(1.5 * HOUR);
  for (const hours of ['', ' ', '0.9', '-1', 'x', 'Infinity']) {
    expect(parseWait(hours)).toBeNull();
  }
});

it('tells what a vault is looked up with', () => {
  const type = (query: string) => recognizeVaultQuery(query)?.type;

  expect(recognizeVaultQuery('  ')).toBeNull();
  expect(type(words(24))).toBe('words');
  expect(recognizeVaultQuery(words(12))).toEqual({
    type: 'some_words',
    count: 12,
  });
  expect(type(' vault1qqqq ')).toBe('vault_id');
  expect(type(`0x${'ab'.repeat(32)}`)).toBe('launcher_id');
  expect(type('txch1qqqq')).toBe('address');
  expect(type('{"kind": "x"}')).toBe('recovery_kit');
  expect(type('something')).toBe('unknown');
});

it('only tidies up words, since anything else could be changed by that', () => {
  expect(cleanVaultQuery(words(24).toUpperCase().replace(/ /g, '\n'))).toBe(
    words(24),
  );
  expect(cleanVaultQuery(' {"A": 1} ')).toBe('{"A": 1}');
});
