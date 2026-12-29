import { OfferState } from '@/state';
import { describe, expect, it } from 'vitest';
import { requestsValue } from './offerUpload';

function requests(requested: object): boolean {
  return requestsValue({
    requested: { tokens: [], nfts: [], options: [], ...requested },
  } as unknown as OfferState);
}

const token = (amount: string) => ({ tokens: [{ asset_id: null, amount }] });

describe('requestsValue of an offer being created', () => {
  it('counts a token amount, an NFT or an option', () => {
    expect(requests(token('0.1'))).toBe(true);
    expect(requests({ nfts: ['nft1abc'] })).toBe(true);
    expect(requests({ options: ['option1abc'] })).toBe(true);
  });

  it('ignores rows that are empty or zero', () => {
    expect(requests({})).toBe(false);
    expect(requests(token(''))).toBe(false);
    expect(requests(token('0'))).toBe(false);
    expect(requests({ nfts: [''], options: [''] })).toBe(false);
  });
});
