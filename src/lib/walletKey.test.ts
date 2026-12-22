import { describe, expect, it } from 'vitest';
import { cleanKey, pickWordsToCheck, recognizeKey } from './walletKey';

const words = (count: number) => Array(count).fill('abandon').join(' ');

describe('wallet keys', () => {
  it('cleans up pasted keys', () => {
    expect(cleanKey('  Abandon,\n ability.  able ')).toBe(
      'abandon ability able',
    );
    expect(cleanKey(' 0xABCD\n')).toBe('0xabcd');
    expect(cleanKey(' \n ')).toBe('');
  });

  it('recognizes seed phrases of 12 and 24 words only', () => {
    expect(recognizeKey(words(12))).toEqual({ type: 'seed_phrase', words: 12 });
    expect(recognizeKey(words(24).replace(/ /g, '\n'))).toEqual({
      type: 'seed_phrase',
      words: 24,
    });
    expect(recognizeKey(words(23))).toEqual({ type: 'words', count: 23 });
    expect(recognizeKey(words(25))).toEqual({ type: 'words', count: 25 });
  });

  it('tells private and public keys apart by length, with or without 0x', () => {
    expect(recognizeKey('a1'.repeat(32))).toEqual({ type: 'private_key' });
    expect(recognizeKey(`0X${'A1'.repeat(32)}`)).toEqual({
      type: 'private_key',
    });
    expect(recognizeKey(`0x${'a1'.repeat(48)}`)).toEqual({
      type: 'public_key',
    });
    expect(recognizeKey('a1'.repeat(33))).toEqual({ type: 'unknown' });
    expect(recognizeKey('g1'.repeat(32))).toEqual({ type: 'unknown' });
  });

  it('spots addresses, which belong in a watch wallet', () => {
    expect(recognizeKey('xch1qqqq')).toEqual({ type: 'address' });
    expect(recognizeKey('txch1qqqq')).toEqual({ type: 'address' });
  });

  it('gives nothing for an empty field, and unknown for a single word', () => {
    expect(recognizeKey('  \n')).toBeNull();
    expect(recognizeKey('abandon')).toEqual({ type: 'unknown' });
  });

  it('checks three different words, in the order they were written', () => {
    for (let attempt = 0; attempt < 50; attempt++) {
      const positions = pickWordsToCheck(12);
      expect(new Set(positions).size).toBe(3);
      expect(positions).toEqual([...positions].sort((a, b) => a - b));
      expect(positions[0]).toBeGreaterThanOrEqual(0);
      expect(positions[2]).toBeLessThan(12);
    }
  });
});
