import { OfferRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { canSubmitToSplash } from './splash';

function offer(
  status: OfferRecord['status'],
  summary: object = {},
): Pick<OfferRecord, 'status' | 'summary'> {
  return {
    status,
    summary: { maker: [{}], taker: [{}], ...summary } as OfferRecord['summary'],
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
});
