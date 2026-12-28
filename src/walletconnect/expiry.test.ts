import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { assertNotExpired, isExpiredRequest } from './expiry';

const NOW = 1_900_000_000;

describe('offer expiry', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW * 1000);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('treats an offer as expired from its expiry second on', () => {
    expect(isExpiredRequest('chia_createOffer', { expiresAt: NOW + 1 })).toBe(
      false,
    );
    expect(isExpiredRequest('chia_createOffer', { expiresAt: NOW })).toBe(true);
    expect(() => assertNotExpired(NOW + 1)).not.toThrow();
    expect(() => assertNotExpired(NOW)).toThrow(
      expect.objectContaining({ code: 'expired' }),
    );
  });

  it('never expires an offer without an expiry, or another method', () => {
    expect(isExpiredRequest('chia_createOffer', {})).toBe(false);
    expect(isExpiredRequest('chia_createPartialOffer', null)).toBe(false);
    expect(isExpiredRequest('chia_takeOffer', { expiresAt: 1 })).toBe(false);
    expect(() => assertNotExpired(undefined)).not.toThrow();
  });
});
