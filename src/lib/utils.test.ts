import { i18n } from '@lingui/core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  formatFiatPrice,
  formatTimestamp,
  isAddress,
  normalizeAssetId,
} from './utils';

beforeEach(() => {
  vi.stubGlobal('navigator', { language: 'en-US' });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('formatFiatPrice', () => {
  it.each([
    [0, '$0.00'],
    [0.00005, '< $0.0001'],
    [0.0001, '$0.00010'],
    [0.00345, '$0.00345'],
    [0.5, '$0.50'],
    [0.999, '$0.999'],
    // Rounds up to 1, so it's shown like 1.
    [0.9996, '$1.00'],
    [1, '$1.00'],
    [1234.5, '$1,234.50'],
  ])('formats %d USD as %s', (price, expected) => {
    expect(formatFiatPrice(price, 'USD')).toBe(expected);
  });

  it('formats in the given currency', () => {
    expect(formatFiatPrice(12.5, 'EUR')).toBe('€12.50');
    expect(formatFiatPrice(0.5, 'EUR')).toBe('€0.50');
  });

  it("uses the currency's own decimal places", () => {
    expect(formatFiatPrice(1234.5, 'JPY')).toBe('¥1,235');
    expect(formatFiatPrice(0, 'JPY')).toBe('¥0');
    expect(formatFiatPrice(0.5, 'JPY')).toBe('¥0.50');
  });
});

describe('isAddress', () => {
  it('tells addresses apart from labels', () => {
    const encoded = 'q'.repeat(58);
    expect(isAddress(`xch1${encoded}`)).toBe(true);
    expect(isAddress(`txch1${encoded}`)).toBe(true);
    expect(isAddress('You')).toBe(false);
    expect(isAddress(`New xch1${encoded} tokens`)).toBe(false);
  });
});

describe('normalizeAssetId', () => {
  it('strips 0x and whitespace and lower-cases the ID', () => {
    expect(normalizeAssetId(' 0xABcd\n')).toBe('abcd');
    expect(normalizeAssetId('0XABCD')).toBe('abcd');
    expect(normalizeAssetId('abcd')).toBe('abcd');
  });
});

describe('formatTimestamp', () => {
  it('formats a timestamp in seconds', () => {
    expect(formatTimestamp(1_700_000_000)).not.toBe('');
  });

  it("doesn't throw for a timestamp that no date can represent", () => {
    i18n.loadAndActivate({ locale: 'en', messages: {} });
    expect(formatTimestamp(10_000_000_000_000)).toBe('Date out of range');
  });
});
