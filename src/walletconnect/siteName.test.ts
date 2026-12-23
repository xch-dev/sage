import { expect, it } from 'vitest';
import { siteName } from './siteName';

it.each([
  ['Example 日本 🌱', 'Example 日本 🌱'],
  ['\u202eppAd \u200bGood', 'ppAd Good'],
  ['\u200b\u2066 ', null],
  ['\u3164\u2800', null],
  ['', null],
  [undefined, null],
])('reads the name %j as %j', (name, expected) => {
  expect(siteName({ name })).toBe(expected);
});

it('has no name for a site without metadata', () => {
  expect(siteName(undefined)).toBeNull();
});
