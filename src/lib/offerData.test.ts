import { afterEach, describe, expect, it, vi } from 'vitest';
import { resolveOfferData } from './offerData';

afterEach(() => vi.unstubAllGlobals());

describe('resolveOfferData', () => {
  it.each([
    'https://dexie.space/offers/ABC',
    'https://dexie.space/offers/ABC/',
    'https://dexie.space/offers/ABC?ref=x/y',
    'https://dexie.space/offers/ABC#top',
  ])('reads the offer id from %s', async (url) => {
    const fetch = vi.fn(async (_url: string) => ({
      json: async () => ({ success: true, offer: { offer: 'offer1abc' } }),
    }));
    vi.stubGlobal('fetch', fetch);

    expect(await resolveOfferData(url, false)).toBe('offer1abc');
    expect(fetch.mock.calls[0][0]).toMatch(/\/v1\/offers\/ABC$/);
  });
});
