import { OfferRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { canSubmitToSplash, isUnencryptedRemote } from './splash';

const asset = (kind: string, amount: string) => ({ asset: { kind }, amount });

function offer(
  status: OfferRecord['status'],
  summary: object = {},
): Pick<OfferRecord, 'status' | 'summary'> {
  return {
    status,
    summary: {
      taker: [asset('token', '1')],
      ...summary,
    } as OfferRecord['summary'],
  };
}

describe('canSubmitToSplash', () => {
  it('only allows active offers', () => {
    expect(canSubmitToSplash(offer('active'))).toBe(true);

    for (const status of [
      'pending',
      'completed',
      'cancelled',
      'expired',
    ] as const) {
      expect(canSubmitToSplash(offer(status))).toBe(false);
    }
  });

  it('only allows partial offers that can still be filled', () => {
    const canSubmit = (
      partial: object,
      status: OfferRecord['status'] = 'active',
    ) =>
      canSubmitToSplash(
        offer(status, {
          partial: {
            is_verified: true,
            remaining_requested_amount: '1',
            ...partial,
          },
        }),
      );

    expect(canSubmit({})).toBe(true);
    expect(canSubmit({}, 'pending')).toBe(false);
    expect(canSubmit({}, 'expired')).toBe(false);
    expect(canSubmit({ remaining_requested_amount: '0' })).toBe(false);
    expect(
      canSubmit({ is_verified: false, remaining_requested_amount: null }),
    ).toBe(false);
    expect(canSubmit({ is_verified: false })).toBe(false);
  });

  it('leaves out offers that request nothing', () => {
    expect(canSubmitToSplash(offer('active', { taker: [] }))).toBe(false);
  });

  it('only checks the amount of a requested token', () => {
    const canSubmit = (...taker: object[]) =>
      canSubmitToSplash(offer('active', { taker }));

    expect(canSubmit(asset('token', '0'))).toBe(false);
    expect(canSubmit(asset('nft', '0'))).toBe(true);
    expect(canSubmit(asset('option', '0'))).toBe(true);
    expect(canSubmit(asset('token', '0'), asset('token', '1'))).toBe(true);
  });
});

describe('isUnencryptedRemote', () => {
  it.each([
    'http://192.168.1.20:4000',
    'HTTP://splash.example.com',
    'http://0.0.0.0:4000',
    'http://[fe80::1]:4000',
    // These only look like this device.
    'http://localhost.example.com:4000',
    'http://127.0.0.1.example.com:4000',
    'http://example.com/localhost',
    // The backend trims these, but they can't be parsed here.
    '\u00a0http://192.168.1.20:4000',
    'http://192.168.1.20:4000\u00a0',
  ])('is true for %s', (url) => {
    expect(isUnencryptedRemote(url)).toBe(true);
  });

  it.each([
    'http://localhost:4000',
    'http://127.0.0.1:4000',
    'http://127.0.0.2:4000',
    'http://127.1:4000',
    'http://[::1]:4000',
    'https://localhost:4000',
    'https://192.168.1.20:4000',
    'https://splash.example.com/submit',
  ])('is false for %s', (url) => {
    expect(isUnencryptedRemote(url)).toBe(false);
  });
});
