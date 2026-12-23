// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { OfferState } from '@/state';

const bindings = vi.hoisted(() => ({
  makeOffer: vi.fn(),
  makePartialOffer: vi.fn(),
  getFeeRate: vi.fn(),
}));

vi.mock('@/bindings', () => ({ commands: bindings }));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: () => Promise.resolve(true) }),
}));
const wallet = vi.hoisted(() => ({ isVault: false }));

vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => wallet }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { precision: 12 } } }),
}));

import { useOfferProcessor } from './useOfferProcessor';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  wallet.isVault = false;
});

const offerState: OfferState = {
  fee: '0.001',
  expiration: null,
  offered: {
    tokens: [{ asset_id: null, amount: '1' }],
    nfts: [],
    options: [],
  },
  requested: {
    tokens: [{ asset_id: null, amount: '2' }],
    nfts: [],
    options: [],
  },
  splitNftOffers: false,
  preSplit: true,
  preSplitFee: '',
} as unknown as OfferState;

async function makeOfferRequest(preSplitFee: string | null) {
  bindings.getFeeRate.mockResolvedValue({
    fee_per_cost: 5,
    minimum_fee_per_cost: 5,
    tiers: [
      { name: 'fast', target_time: 60, fee_per_cost: 12 },
      { name: 'standard', target_time: 300, fee_per_cost: 8 },
      { name: 'economy', target_time: 3600, fee_per_cost: 5 },
    ],
  });
  bindings.makeOffer.mockResolvedValue({
    offer: 'offer1',
    offer_id: 'id',
    pre_split_transaction_id: null,
  });

  const { result } = renderHook(() =>
    useOfferProcessor({ offerState, splitNftOffers: false, preSplitFee }),
  );

  await act(() => result.current.processOffer());

  expect(bindings.makeOffer).toHaveBeenCalledTimes(1);
  return bindings.makeOffer.mock.calls[0][0];
}

describe('useOfferProcessor', () => {
  it('says outright what a vault should do, instead of its defaults', async () => {
    wallet.isVault = true;
    expect(await makeOfferRequest(null)).toMatchObject({
      never_expires: true,
      reserve_coins: false,
    });

    bindings.makeOffer.mockClear();
    expect(await makeOfferRequest('0.001')).toMatchObject({
      never_expires: true,
      reserve_coins: true,
      pre_split_fee: '1000000000',
    });
  });

  it("doesn't ask other wallets for what only vaults do", async () => {
    const request = await makeOfferRequest(null);
    expect(request).not.toHaveProperty('never_expires');
    expect(request).not.toHaveProperty('reserve_coins');
  });

  it("prices an automatic split fee at its tier's rate", async () => {
    const request = await makeOfferRequest('auto:standard');
    expect(request.require_explicit_terms).toBe(true);
    expect(request.pre_split_fee).toBe('0');
    expect(request.pre_split_fee_per_cost).toBe(8);
    // The offer's own fee is always an amount.
    expect(request.fee).toBe('1000000000');
  });

  it('prices an automatic split fee at a chosen rate', async () => {
    const request = await makeOfferRequest('auto:7');
    expect(request.pre_split_fee).toBe('0');
    expect(request.pre_split_fee_per_cost).toBe(7);
  });

  it('pays an entered split fee as is', async () => {
    const request = await makeOfferRequest('0.0001');
    expect(request.pre_split_fee).toBe('100000000');
    expect(request.pre_split_fee_per_cost).toBeNull();
  });

  it("doesn't split without a split fee", async () => {
    const request = await makeOfferRequest(null);
    expect(request.pre_split_fee).toBeNull();
    expect(request.pre_split_fee_per_cost).toBeNull();
  });

  describe('partial offers', () => {
    const partialState = {
      ...offerState,
      requested: {
        tokens: [{ asset_id: 'aa', amount: '2' }],
        nfts: [],
        options: [],
      },
      partial: true,
      partialMinAmount: '0.5',
      partialRequiredFee: '',
    } as unknown as OfferState;

    async function process(state: OfferState) {
      bindings.makeOffer.mockResolvedValue({
        offer: 'offer1',
        offer_id: 'id',
        pre_split_transaction_id: null,
      });
      bindings.makePartialOffer.mockResolvedValue({
        offer: 'partial1',
        offer_id: 'id',
        transaction_id: 'tx',
      });

      const { result } = renderHook(() =>
        useOfferProcessor({
          offerState: state,
          splitNftOffers: false,
          preSplitFee: null,
        }),
      );

      await act(() => result.current.processOffer());

      return result.current.createdOffers;
    }

    it('makes a partial offer with its terms in mojos', async () => {
      const created = await process(partialState);

      expect(bindings.makeOffer).not.toHaveBeenCalled();
      expect(bindings.makePartialOffer).toHaveBeenCalledWith({
        require_explicit_terms: true,
        offered_asset: { asset_id: null, amount: '1000000000000' },
        requested_asset: { asset_id: 'aa', amount: '2000' },
        min_requested_amount: '500',
        required_fee: null,
        expires_at_second: null,
        fee: '1000000000',
      });
      // It can't be filled until its funds are locked on chain.
      expect(created).toEqual([
        { offer: 'partial1', offerId: 'id', isPending: true },
      ]);
    });

    it('keeps an explicitly reviewed hash for both offer types', async () => {
      const hash = '07'.repeat(32);
      for (const partial of [false, true]) {
        await process({
          ...partialState,
          partial,
          requested: {
            ...partialState.requested,
            tokens: [{ asset_id: 'aa', amount: '2', hidden_puzzle_hash: hash }],
          },
        });
      }
      expect(
        bindings.makeOffer.mock.calls[0][0].requested_assets[0]
          .hidden_puzzle_hash,
      ).toBe(hash);
      expect(
        bindings.makePartialOffer.mock.calls[0][0].requested_asset
          .hidden_puzzle_hash,
      ).toBe(hash);
    });

    it('sends the taker fee in mojos', async () => {
      await process({ ...partialState, partialRequiredFee: '0.000001' });

      expect(bindings.makePartialOffer.mock.calls[0][0].required_fee).toBe(
        '1000000',
      );
    });

    it("makes a normal offer when the assets can't be offered partially", async () => {
      await process({ ...partialState, requested: offerState.requested });

      expect(bindings.makePartialOffer).not.toHaveBeenCalled();
      expect(bindings.makeOffer).toHaveBeenCalledTimes(1);
    });
  });
});
