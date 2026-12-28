import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('./bindings', () => ({
  commands: { logout: vi.fn() },
  events: { syncEvent: { listen: vi.fn(() => Promise.resolve(vi.fn())) } },
}));

import { commands } from './bindings';
import {
  initializeWalletState,
  logoutAndUpdateState,
  OfferState,
  splitOfferNfts,
  useOfferState,
} from './state';

const offer: OfferState = {
  fee: '0',
  offered: { tokens: [], nfts: ['nft1a', 'nft1b'], options: [] },
  requested: { tokens: [], nfts: [], options: [] },
  expiration: null,
  splitNftOffers: false,
  preSplit: false,
  preSplitFee: '0',
};

afterEach(() => useOfferState.setState(null));

describe('splitOfferNfts', () => {
  it('turns on one offer per NFT for an offer being made', () => {
    useOfferState.setState(offer);
    splitOfferNfts();
    expect(useOfferState.getState()).toEqual({
      ...offer,
      splitNftOffers: true,
    });
  });

  it('leaves a cleared offer cleared', () => {
    splitOfferNfts();
    expect(useOfferState.getState()).toBeNull();
  });
});

it('keeps the current wallet available for retry on logout failure', async () => {
  const setWallet = vi.fn();
  initializeWalletState(setWallet);
  useOfferState.setState(offer);
  vi.mocked(commands.logout).mockRejectedValueOnce(new Error('failed'));
  await expect(logoutAndUpdateState()).rejects.toThrow('failed');
  expect(setWallet).not.toHaveBeenCalled();
  expect(useOfferState.getState()).toEqual(offer);
  await logoutAndUpdateState();
  expect(setWallet).toHaveBeenCalledWith(null);
  expect(useOfferState.getState()).toBeNull();
});
