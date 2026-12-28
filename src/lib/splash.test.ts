import { OfferRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { canSubmitToSplash } from './splash';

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

  it('leaves out partial offers and offers that request nothing', () => {
    expect(canSubmitToSplash(offer('active', { partial: {} }))).toBe(false);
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
