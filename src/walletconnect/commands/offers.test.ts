import { i18n } from '@lingui/core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    cancelOffer: vi.fn(),
    deleteOffer: vi.fn(),
    getOffer: vi.fn(),
    getOffers: vi.fn(),
    getToken: vi.fn(),
    importOffer: vi.fn(),
    makeOffer: vi.fn(),
    makePartialOffer: vi.fn(),
    takeOffer: vi.fn(),
    viewOffer: vi.fn(),
  },
}));

vi.mock('@/bindings', () => ({
  commands: mocks.commands,
  events: { syncEvent: { listen: vi.fn() } },
}));

const {
  handleCancelOffer,
  handleCreateOffer,
  handleCreatePartialOffer,
  handleGetAllOffers,
  handleGetOfferRecord,
  handleImportOffer,
  handleTakeOffer,
} = await import('./offers');
const { parseCommand, requiresApproval, walletConnectCommands } =
  await import('../commands');
const { handleCommand, shouldShowRequestError } = await import('../handler');
const { WalletConnectError } = await import('../errors');
const { onOffersChanged } = await import('@/lib/offerChanges');

i18n.loadAndActivate({ locale: 'en', messages: {} });

const context = {
  promptIfEnabled: () => Promise.resolve(true),
  isReadOnly: false,
};

describe('chia_cancelOffer', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    mocks.commands.getOffer.mockResolvedValue({
      offer: { kind: 'normal', status: 'active' },
    });
  });

  it('cancels on-chain by default', async () => {
    await handleCancelOffer(
      parseCommand('chia_cancelOffer', { id: 'abc', fee: 5 }),
      context,
    );

    expect(mocks.commands.cancelOffer).toHaveBeenCalledWith({
      offer_id: 'abc',
      fee: 5,
      auto_submit: true,
    });
    expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
  });

  it('only deletes the offer when offChain is set', async () => {
    await handleCancelOffer(
      parseCommand('chia_cancelOffer', { id: 'abc', fee: 5, offChain: true }),
      context,
    );

    expect(mocks.commands.deleteOffer).toHaveBeenCalledWith({
      offer_id: 'abc',
    });
    expect(mocks.commands.cancelOffer).not.toHaveBeenCalled();
  });

  it('cancels on-chain when offChain is false', async () => {
    await handleCancelOffer(
      parseCommand('chia_cancelOffer', { id: 'abc', offChain: false }),
      context,
    );

    expect(mocks.commands.cancelOffer).toHaveBeenCalled();
    expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
  });

  it('fails instead of deleting an offer the wallet does not have', async () => {
    mocks.commands.getOffer.mockRejectedValue({ kind: 'not_found' });

    await expect(
      handleCancelOffer(
        parseCommand('chia_cancelOffer', { id: 'missing', offChain: true }),
        context,
      ),
    ).rejects.toEqual({ kind: 'not_found' });
    expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
  });

  it('refuses to delete a partial offer that still holds funds', async () => {
    mocks.commands.getOffer.mockResolvedValue({
      offer: {
        kind: 'partial',
        status: 'expired',
        summary: { partial: { is_verified: true } },
      },
    });

    await expect(
      handleCancelOffer(
        parseCommand('chia_cancelOffer', { id: 'abc', offChain: true }),
        context,
      ),
    ).rejects.toThrow('on chain');
    expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
  });

  it('deletes a partial offer that has ended', async () => {
    mocks.commands.getOffer.mockResolvedValue({
      offer: {
        kind: 'partial',
        status: 'cancelled',
        summary: { partial: { is_verified: true } },
      },
    });

    await handleCancelOffer(
      parseCommand('chia_cancelOffer', { id: 'abc', offChain: true }),
      context,
    );

    expect(mocks.commands.deleteOffer).toHaveBeenCalledWith({
      offer_id: 'abc',
    });
  });

  it('does not delete the offer if authentication fails', async () => {
    await expect(
      handleCancelOffer(
        parseCommand('chia_cancelOffer', { id: 'abc', offChain: true }),
        { ...context, promptIfEnabled: () => Promise.resolve(false) },
      ),
    ).rejects.toThrow('Authentication failed');
    expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
  });

  it.each(['true', 1])(
    'does not treat offChain %j as off-chain for a read-only wallet',
    async (offChain) => {
      await expect(
        handleCommand(
          'chia_cancelOffer',
          { id: 'abc', offChain },
          { ...context, isReadOnly: true },
        ),
      ).rejects.toThrow('read-only');
      expect(mocks.commands.deleteOffer).not.toHaveBeenCalled();
    },
  );

  it('allows off-chain cancellation from a read-only wallet', async () => {
    await expect(
      handleCommand(
        'chia_cancelOffer',
        { id: 'abc', offChain: true },
        { ...context, isReadOnly: true },
      ),
    ).resolves.toEqual({});

    await expect(
      handleCommand(
        'chia_cancelOffer',
        { id: 'abc' },
        { ...context, isReadOnly: true },
      ),
    ).rejects.toThrow('read-only');
  });
});

describe('chia_createOffer', () => {
  const inAnHour = Math.floor(Date.now() / 1000) + 60 * 60;

  beforeEach(() => {
    vi.resetAllMocks();
    mocks.commands.getToken.mockResolvedValue({ token: null });
    mocks.commands.makeOffer.mockResolvedValue({
      offer: 'offer1abc',
      offer_id: 'id',
    });
  });

  it('does not request a revocable asset that was not shown as one', async () => {
    mocks.commands.getToken.mockImplementation(async ({ asset_id }) => ({
      token: { revocation_address: asset_id === 'bb' ? 'xch1revoker' : null },
    }));

    const create = (assetId: string, hiddenPuzzleHash?: string) =>
      handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: '', amount: 1000 }],
          requestAssets: [
            { assetId: 'nft1abc', amount: 1 },
            { assetId: 'aa', amount: 50 },
            { assetId, hiddenPuzzleHash, amount: 50 },
          ],
        }),
        context,
      );

    await expect(create('bb')).rejects.toThrow('revocable');
    expect(mocks.commands.makeOffer).not.toHaveBeenCalled();

    await create('cc');
    await create('bb', 'dd');
    expect(mocks.commands.makeOffer).toHaveBeenCalledTimes(2);
    expect(mocks.commands.getToken).not.toHaveBeenCalledWith({
      asset_id: 'nft1abc',
    });
  });

  it.each([true, false])(
    'keeps the reviewed reservation choice %s',
    async (reserveCoins) => {
      await handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: '', amount: 1000 }],
          requestAssets: [{ assetId: 'aa', amount: 50 }],
          fee: 3,
          preSplitFee: '5',
        }),
        { ...context, reserveCoins },
      );
      expect(mocks.commands.makeOffer).toHaveBeenCalledWith(
        expect.objectContaining({
          reserve_coins: reserveCoins,
          fee: 3,
          pre_split_fee: '5',
          pre_split_fee_per_cost: null,
        }),
      );
    },
  );

  it('makes an offer that never expires by default', async () => {
    await expect(
      handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: '', amount: 1000 }],
          requestAssets: [{ assetId: 'aa', amount: 50 }],
        }),
        context,
      ),
    ).resolves.toEqual({ offer: 'offer1abc', id: 'id' });

    expect(mocks.commands.makeOffer).toHaveBeenCalledWith(
      expect.objectContaining({ expires_at_second: null }),
    );
  });

  it('passes the expiry through', async () => {
    await handleCreateOffer(
      parseCommand('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 1000 }],
        requestAssets: [{ assetId: 'aa', amount: 50 }],
        fee: 3,
        expiresAt: inAnHour,
      }),
      context,
    );

    expect(mocks.commands.makeOffer).toHaveBeenCalledWith({
      require_explicit_terms: true,
      reserve_coins: false,
      fee: 3,
      offered_assets: [
        { asset_id: null, hidden_puzzle_hash: undefined, amount: 1000 },
      ],
      requested_assets: [
        { asset_id: 'aa', hidden_puzzle_hash: undefined, amount: 50 },
      ],
      expires_at_second: inAnHour,
    });
  });

  it('splits the coins first when asked, and returns the split transaction', async () => {
    mocks.commands.makeOffer.mockResolvedValue({
      offer: 'offer1abc',
      offer_id: 'id',
      pre_split_transaction_id: 'split',
    });

    await expect(
      handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: 'aa', amount: 100_000_000 }],
          requestAssets: [{ assetId: '', amount: 50 }],
          fee: 3,
          preSplitFee: 1000,
        }),
        context,
      ),
    ).resolves.toEqual({
      offer: 'offer1abc',
      id: 'id',
      preSplitTransactionId: 'split',
    });

    expect(mocks.commands.makeOffer).toHaveBeenCalledWith(
      expect.objectContaining({
        fee: 3,
        pre_split_fee: 1000,
        pre_split_fee_per_cost: null,
      }),
    );
  });

  it.each([0, '1000'])(
    'keeps a fixed split fee of %s without a rate',
    async (preSplitFee) => {
      const result = await handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: 'aa', amount: 100 }],
          requestAssets: [{ assetId: '', amount: 50 }],
          preSplitFee,
        }),
        context,
      );

      expect(result).not.toHaveProperty('preSplitTransactionId');
      expect(mocks.commands.makeOffer).toHaveBeenCalledWith(
        expect.objectContaining({
          pre_split_fee: preSplitFee,
          pre_split_fee_per_cost: null,
        }),
      );
    },
  );

  it('does not split unless asked, and says nothing of a split', async () => {
    await expect(
      handleCreateOffer(
        parseCommand('chia_createOffer', {
          offerAssets: [{ assetId: 'aa', amount: 100 }],
          requestAssets: [{ assetId: '', amount: 50 }],
        }),
        context,
      ),
    ).resolves.toEqual({ offer: 'offer1abc', id: 'id' });

    const request = mocks.commands.makeOffer.mock.calls[0][0];
    expect(request).not.toHaveProperty('pre_split_fee');
    expect(request).not.toHaveProperty('pre_split_fee_per_cost');
  });

  it('rejects a split rate even without a fixed fee', () => {
    expect(() =>
      parseCommand('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 1000 }],
        requestAssets: [{ assetId: 'aa', amount: 50 }],
        preSplitFeePerCost: 5,
      }),
    ).toThrow(/fixed split fee/);
  });

  it.each([
    -1,
    0.5,
    Number.MAX_SAFE_INTEGER + 1,
    '1e3',
    '18446744073709551616',
  ])('rejects an invalid split fee of %s', (preSplitFee) => {
    expect(() =>
      parseCommand('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 1000 }],
        requestAssets: [{ assetId: 'aa', amount: 50 }],
        preSplitFee,
      }),
    ).toThrow();
  });

  it.each([
    ['positive', 5],
    ['zero', 0],
    ['negative', -1],
    ['not finite', Number.POSITIVE_INFINITY],
  ])('rejects a split fee rate that is %s', (_, preSplitFeePerCost) => {
    expect(() =>
      parseCommand('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 1000 }],
        requestAssets: [{ assetId: 'aa', amount: 50 }],
        preSplitFee: 1,
        preSplitFeePerCost,
      }),
    ).toThrow();
  });

  it.each([
    ['zero', 0],
    ['not a whole second', inAnHour + 0.5],
    ['after the year 9999', 253_402_300_800],
  ])('rejects an expiry that is %s', (_, expiresAt) => {
    expect(() =>
      parseCommand('chia_createOffer', {
        offerAssets: [{ assetId: '', amount: 1000 }],
        requestAssets: [{ assetId: 'aa', amount: 50 }],
        expiresAt,
      }),
    ).toThrow();
  });

  it.each(['chia_createOffer', 'chia_createPartialOffer'] as const)(
    '%s rejects the expiresAtSecond spelling',
    (method) => {
      const params =
        method === 'chia_createOffer'
          ? { offerAssets: [], requestAssets: [] }
          : {
              offerAsset: { assetId: '', amount: 1000 },
              requestAsset: { assetId: 'aa', amount: 50 },
            };

      expect(() =>
        parseCommand(method, { ...params, expiresAtSecond: inAnHour }),
      ).toThrow('Use expiresAt, not expiresAtSecond');
    },
  );

  it('accepts a past expiry when parsing, since it is checked on approval', () => {
    expect(
      parseCommand('chia_createOffer', {
        offerAssets: [],
        requestAssets: [],
        expiresAt: 1,
      }).expiresAt,
    ).toBe(1);
  });

  describe('when the offer expires before it is made', () => {
    beforeEach(() => {
      vi.useFakeTimers();
      vi.setSystemTime(1_900_000_000_000);
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    // The user takes two minutes to sign in, by which time the offer has
    // expired.
    const slowContext = {
      isReadOnly: false,
      promptIfEnabled: () => {
        vi.advanceTimersByTime(2 * 60 * 1000);
        return Promise.resolve(true);
      },
    };

    it('does not make a normal offer', async () => {
      await expect(
        handleCreateOffer(
          parseCommand('chia_createOffer', {
            offerAssets: [{ assetId: '', amount: 1000 }],
            requestAssets: [{ assetId: 'aa', amount: 50 }],
            expiresAt: 1_900_000_060,
          }),
          slowContext,
        ),
      ).rejects.toMatchObject({ code: 'expired' });
      expect(mocks.commands.makeOffer).not.toHaveBeenCalled();
    });

    it('does not make a partial offer', async () => {
      await expect(
        handleCreatePartialOffer(
          parseCommand('chia_createPartialOffer', {
            offerAsset: { assetId: '', amount: 1000 },
            requestAsset: { assetId: 'aa', amount: 50 },
            expiresAt: 1_900_000_060,
          }),
          slowContext,
        ),
      ).rejects.toMatchObject({ code: 'expired' });
      expect(mocks.commands.makePartialOffer).not.toHaveBeenCalled();
    });
  });
});

describe('partial offers', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('makes a partial offer', async () => {
    mocks.commands.getToken.mockResolvedValue({ token: null });
    mocks.commands.makePartialOffer.mockResolvedValue({
      offer: 'partial1abc',
      offer_id: 'id',
      transaction_id: 'tx',
    });

    await expect(
      handleCreatePartialOffer(
        parseCommand('chia_createPartialOffer', {
          offerAsset: { assetId: '', amount: 1000 },
          requestAsset: { assetId: 'aa', amount: 50 },
          minRequestAmount: 5,
          fee: 7,
        }),
        context,
      ),
    ).resolves.toEqual({
      offer: 'partial1abc',
      id: 'id',
      transactionId: 'tx',
    });

    expect(mocks.commands.makePartialOffer).toHaveBeenCalledWith({
      require_explicit_terms: true,
      offered_asset: {
        asset_id: null,
        hidden_puzzle_hash: undefined,
        amount: 1000,
      },
      requested_asset: {
        asset_id: 'aa',
        hidden_puzzle_hash: undefined,
        amount: 50,
      },
      min_requested_amount: 5,
      required_fee: null,
      expires_at_second: null,
      fee: 7,
    });
  });

  it('does not request a revocable asset that was not shown as one', async () => {
    mocks.commands.getToken.mockResolvedValue({
      token: { revocation_address: 'xch1revoker' },
    });

    await expect(
      handleCreatePartialOffer(
        parseCommand('chia_createPartialOffer', {
          offerAsset: { assetId: '', amount: 1000 },
          requestAsset: { assetId: 'aa', amount: 50 },
        }),
        context,
      ),
    ).rejects.toThrow('revocable');
    expect(mocks.commands.makePartialOffer).not.toHaveBeenCalled();
  });

  it('requests a revocable asset with the hash that was approved', async () => {
    mocks.commands.makePartialOffer.mockResolvedValue({
      offer: 'partial1abc',
      offer_id: 'id',
      transaction_id: 'tx',
    });

    await handleCreatePartialOffer(
      parseCommand('chia_createPartialOffer', {
        offerAsset: { assetId: '', amount: 1000 },
        requestAsset: { assetId: 'aa', hiddenPuzzleHash: 'bb', amount: 50 },
      }),
      context,
    );

    expect(mocks.commands.getToken).not.toHaveBeenCalled();
    expect(mocks.commands.makePartialOffer).toHaveBeenCalledWith(
      expect.objectContaining({
        requested_asset: {
          asset_id: 'aa',
          hidden_puzzle_hash: 'bb',
          amount: 50,
        },
      }),
    );
  });

  it('does not make a partial offer from a read-only wallet', async () => {
    await expect(
      handleCommand(
        'chia_createPartialOffer',
        {
          offerAsset: { assetId: '', amount: 1000 },
          requestAsset: { assetId: 'aa', amount: 50 },
        },
        { ...context, isReadOnly: true },
      ),
    ).rejects.toThrow('read-only');
    expect(mocks.commands.makePartialOffer).not.toHaveBeenCalled();
  });

  it('takes the amount that was asked for', async () => {
    mocks.commands.takeOffer.mockResolvedValue({ transaction_id: 'tx' });

    await handleTakeOffer(
      parseCommand('chia_takeOffer', { offer: 'partial1abc', amount: 25 }),
      context,
    );

    expect(mocks.commands.takeOffer).toHaveBeenCalledWith({
      offer: 'partial1abc',
      fee: 0,
      amount: 25,
      auto_submit: true,
    });
  });

  it('does not take a partial offer for an amount that was not approved', async () => {
    mocks.commands.viewOffer.mockResolvedValue({
      offer: { partial: { remaining_requested_amount: 40 } },
    });

    await expect(
      handleTakeOffer(
        parseCommand('chia_takeOffer', { offer: 'partial1abc' }),
        context,
      ),
    ).rejects.toThrow('has to be approved');
    expect(mocks.commands.takeOffer).not.toHaveBeenCalled();
  });

  it('takes the whole offer when no amount is given', async () => {
    mocks.commands.viewOffer.mockResolvedValue({ offer: { partial: null } });
    mocks.commands.takeOffer.mockResolvedValue({ transaction_id: 'tx' });

    await handleTakeOffer(
      parseCommand('chia_takeOffer', { offer: 'offer1abc', fee: 3 }),
      context,
    );

    expect(mocks.commands.takeOffer).toHaveBeenCalledWith({
      offer: 'offer1abc',
      fee: 3,
      amount: null,
      auto_submit: true,
    });
  });

  it('imports an offer', async () => {
    mocks.commands.importOffer.mockResolvedValue({ offer_id: 'id' });

    await expect(
      handleImportOffer(
        parseCommand('chia_importOffer', { offer: 'partial1abc' }),
      ),
    ).resolves.toEqual({ id: 'id' });
    expect(mocks.commands.importOffer).toHaveBeenCalledWith({
      offer: 'partial1abc',
    });
  });
});

const xch = {
  asset_id: null,
  name: 'Chia',
  ticker: 'XCH',
  precision: 12,
  icon_url: null,
  description: null,
  is_sensitive_content: false,
  is_visible: true,
  revocation_address: null,
  kind: 'token',
};

const nft = {
  ...xch,
  asset_id: 'nft1abc',
  name: 'Some NFT',
  ticker: null,
  precision: 0,
  kind: 'nft',
};

const record = {
  offer_id: 'aa'.repeat(32),
  offer: 'offer1xyz',
  kind: 'normal',
  status: 'active',
  creation_timestamp: 1700000000,
  summary: {
    fee: 1000,
    maker: [
      {
        asset: nft,
        amount: 1,
        // The backend stores an NFT's royalty rate here, in basis points.
        royalty: 500,
        nft_royalty: {
          royalty_address: 'xch1royalty',
          royalty_basis_points: 500,
        },
        option_assets: null,
        nft_metadata_updater_kind: 'default',
      },
    ],
    taker: [
      {
        asset: xch,
        amount: '5000000000000',
        royalty: 150000000000,
        nft_royalty: null,
        option_assets: null,
        nft_metadata_updater_kind: null,
      },
    ],
    expiration_height: null,
    expiration_timestamp: 1800000000,
  },
};

const expected = {
  id: 'aa'.repeat(32),
  kind: 'normal',
  status: 'active',
  creationTimestamp: 1700000000,
  expirationHeight: null,
  expirationTimestamp: 1800000000,
  fee: '1000',
  offered: [
    {
      assetId: 'nft1abc',
      kind: 'nft',
      name: 'Some NFT',
      ticker: null,
      precision: 0,
      amount: '1',
      royalty: '0',
      royaltyBasisPoints: 500,
      revocationAddress: null,
    },
  ],
  requested: [
    {
      assetId: null,
      kind: 'token',
      name: 'Chia',
      ticker: 'XCH',
      precision: 12,
      amount: '5000000000000',
      royalty: '150000000000',
      royaltyBasisPoints: null,
      revocationAddress: null,
    },
  ],
  partial: null,
};
const expectedWithOffer = { ...expected, offer: 'offer1xyz' };

const cat = {
  ...xch,
  asset_id: 'cc'.repeat(32),
  name: 'Token',
  ticker: 'TKN',
  precision: 3,
};

const partialRecord = {
  offer_id: 'dd'.repeat(32),
  offer: 'offer1partial',
  kind: 'partial',
  status: 'active',
  creation_timestamp: 1700000000,
  summary: {
    fee: 0,
    maker: [
      { ...record.summary.taker[0], asset: cat, amount: 1000, royalty: 0 },
    ],
    taker: [{ ...record.summary.taker[0], amount: 2000, royalty: 0 }],
    expiration_height: null,
    expiration_timestamp: null,
    partial: {
      coin_id: 'ee'.repeat(32),
      is_verified: true,
      total_offered_amount: 1000,
      remaining_offered_amount: 600,
      filled_offered_amount: 400,
      filled_requested_amount: '800',
      remaining_requested_amount: 1200,
      min_requested_amount: 100,
      required_fee: null,
      price_numerator: 1,
      price_denominator: 2,
      fills: [
        {
          coin_id: 'ff'.repeat(32),
          requested_amount: 800,
          offered_amount: 400,
          height: 123,
          timestamp: 1700000100,
        },
      ],
    },
  },
};

describe('chia_getAllOffers', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    mocks.commands.getOffers.mockResolvedValue({ offers: [record], total: 7 });
  });

  it('lists a page of offers with their assets', async () => {
    const result = await handleGetAllOffers(
      parseCommand('chia_getAllOffers', undefined),
    );

    expect(mocks.commands.getOffers).toHaveBeenCalledWith({
      offset: 0,
      limit: 50,
      status: null,
      kind: null,
      sort_mode: null,
      ascending: false,
    });
    expect(result).toEqual({ offers: [expected], total: 7 });
  });

  it('passes paging, status and sorting through', async () => {
    await handleGetAllOffers(
      parseCommand('chia_getAllOffers', {
        offset: 10,
        limit: 20,
        status: 'completed',
        kind: 'partial',
        sortMode: 'expiration',
        ascending: true,
      }),
    );

    expect(mocks.commands.getOffers).toHaveBeenCalledWith({
      offset: 10,
      limit: 20,
      status: 'completed',
      kind: 'partial',
      sort_mode: 'expiration',
      ascending: true,
    });
  });

  it('leaves out the offer strings unless asked', async () => {
    for (const params of [undefined, { includeOfferData: false }]) {
      const result = await handleGetAllOffers(
        parseCommand('chia_getAllOffers', params),
      );

      expect(result.offers[0]).not.toHaveProperty('offer');
    }
  });

  it('includes the offer strings when asked', async () => {
    const result = await handleGetAllOffers(
      parseCommand('chia_getAllOffers', { includeOfferData: true }),
    );

    expect(result.offers).toEqual([expectedWithOffer]);
  });

  it("includes a partial offer's terms and progress", async () => {
    mocks.commands.getOffers.mockResolvedValue({
      offers: [partialRecord],
      total: 1,
    });

    const { offers } = await handleGetAllOffers(
      parseCommand('chia_getAllOffers', { includeOfferData: true }),
    );

    expect(offers[0]).toMatchObject({
      id: 'dd'.repeat(32),
      kind: 'partial',
      offered: [{ assetId: 'cc'.repeat(32), amount: '1000' }],
      requested: [{ assetId: null, amount: '2000' }],
      offer: 'offer1partial',
    });
    expect(offers[0].partial).toEqual({
      coinId: 'ee'.repeat(32),
      isVerified: true,
      totalOfferedAmount: '1000',
      remainingOfferedAmount: '600',
      filledOfferedAmount: '400',
      filledRequestedAmount: '800',
      remainingRequestedAmount: '1200',
      minRequestedAmount: '100',
      requiredFee: null,
      priceNumerator: '1',
      priceDenominator: '2',
      fills: [
        {
          coinId: 'ff'.repeat(32),
          requestedAmount: '800',
          offeredAmount: '400',
          height: 123,
          timestamp: 1700000100,
        },
      ],
    });
  });

  it('leaves out the offer string of a partial offer whose terms are unknown', async () => {
    mocks.commands.getOffers.mockResolvedValue({
      offers: [{ ...partialRecord, offer: '' }],
      total: 1,
    });

    const { offers } = await handleGetAllOffers(
      parseCommand('chia_getAllOffers', { includeOfferData: true }),
    );

    expect(offers[0]).not.toHaveProperty('offer');
  });

  it.each([
    { limit: 0 },
    { limit: 101 },
    { offset: -1 },
    { status: 'open' },
    { kind: 'whole' },
  ])('rejects %j', (params) => {
    expect(() => parseCommand('chia_getAllOffers', params)).toThrow();
  });

  it('does not ask the user', () => {
    expect(walletConnectCommands.chia_getAllOffers.confirm).toBe(false);
  });

  it('works from a read-only wallet', async () => {
    await expect(
      handleCommand('chia_getAllOffers', {}, { ...context, isReadOnly: true }),
    ).resolves.toEqual({ offers: [expected], total: 7 });
  });
});

describe('chia_getOfferRecord', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('returns one offer by id', async () => {
    mocks.commands.getOffer.mockResolvedValue({ offer: record });

    await expect(
      handleGetOfferRecord(
        parseCommand('chia_getOfferRecord', { id: 'aa'.repeat(32) }),
      ),
    ).resolves.toEqual(expected);
    expect(mocks.commands.getOffer).toHaveBeenCalledWith({
      offer_id: 'aa'.repeat(32),
    });
  });

  it('leaves out the offer string when asked', async () => {
    mocks.commands.getOffer.mockResolvedValue({ offer: record });

    const result = await handleGetOfferRecord(
      parseCommand('chia_getOfferRecord', {
        id: 'aa'.repeat(32),
        includeOfferData: false,
      }),
    );

    expect(result).not.toHaveProperty('offer');
  });

  it('includes the offer string when asked', async () => {
    mocks.commands.getOffer.mockResolvedValue({ offer: record });

    await expect(
      handleGetOfferRecord(
        parseCommand('chia_getOfferRecord', {
          id: 'aa'.repeat(32),
          includeOfferData: true,
        }),
      ),
    ).resolves.toEqual(expectedWithOffer);
  });

  it('fails with a not_found code for an offer the wallet does not have', async () => {
    mocks.commands.getOffer.mockRejectedValue({
      kind: 'not_found',
      reason: 'Missing offer',
    });

    const error = await handleGetOfferRecord(
      parseCommand('chia_getOfferRecord', { id: 'bb'.repeat(32) }),
    ).catch((error: unknown) => error);

    expect(error).toBeInstanceOf(WalletConnectError);
    expect(error).toMatchObject({
      code: 'not_found',
      message: 'Missing offer',
    });
  });

  it('passes other failures through', async () => {
    mocks.commands.getOffer.mockRejectedValue({ kind: 'database' });

    await expect(
      handleGetOfferRecord(
        parseCommand('chia_getOfferRecord', { id: 'bb'.repeat(32) }),
      ),
    ).rejects.toEqual({ kind: 'database' });
  });

  it.each(['', 'bb', 'zz'.repeat(32), `0x${'aa'.repeat(32)}`])(
    'rejects the id %j',
    (id) => {
      expect(() => parseCommand('chia_getOfferRecord', { id })).toThrow();
    },
  );

  it('does not ask the user', () => {
    expect(walletConnectCommands.chia_getOfferRecord.confirm).toBe(false);
  });

  it('works from a read-only wallet', async () => {
    mocks.commands.getOffer.mockResolvedValue({ offer: record });

    await expect(
      handleCommand(
        'chia_getOfferRecord',
        { id: 'aa'.repeat(32) },
        { ...context, isReadOnly: true },
      ),
    ).resolves.toEqual(expected);
  });
});

describe('shouldShowRequestError', () => {
  it('does not show a lookup that found no offer', () => {
    expect(
      shouldShowRequestError(
        'chia_getOfferRecord',
        new WalletConnectError('Missing offer', 'not_found'),
      ),
    ).toBe(false);
  });

  it('shows other failures of a lookup', () => {
    expect(
      shouldShowRequestError('chia_getOfferRecord', { kind: 'database' }),
    ).toBe(true);
    expect(
      shouldShowRequestError('chia_getOfferRecord', new Error('failed')),
    ).toBe(true);
  });

  it('shows a missing offer when the user asked to cancel it', () => {
    expect(
      shouldShowRequestError('chia_cancelOffer', { kind: 'not_found' }),
    ).toBe(true);
    expect(
      shouldShowRequestError(
        'chia_cancelOffer',
        new WalletConnectError('Missing offer', 'not_found'),
      ),
    ).toBe(true);
  });

  it('does not show a request the user declined', () => {
    expect(shouldShowRequestError('chia_send', { kind: 'cancelled' })).toBe(
      false,
    );
  });
});

describe('offer changes', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('tells the Offers page when a request changes an offer', async () => {
    const listener = vi.fn();
    const stop = onOffersChanged(listener);

    await handleCommand(
      'chia_cancelOffer',
      { id: 'abc', offChain: true },
      context,
    ).catch(() => undefined);
    expect(listener).not.toHaveBeenCalled();

    mocks.commands.getOffer.mockResolvedValue({ offer: record });
    await handleCommand(
      'chia_cancelOffer',
      { id: 'abc', offChain: true },
      context,
    );
    expect(listener).toHaveBeenCalledTimes(1);

    mocks.commands.getOffers.mockResolvedValue({ offers: [], total: 0 });
    await handleCommand('chia_getAllOffers', {}, context);
    expect(listener).toHaveBeenCalledTimes(1);

    stop();
  });
});

describe('requiresApproval', () => {
  it('asks before sharing signed offers, and only then', () => {
    for (const command of [
      'chia_getAllOffers',
      'chia_getOfferRecord',
    ] as const) {
      expect(requiresApproval(command, { includeOfferData: true })).toBe(true);
      expect(requiresApproval(command, { includeOfferData: false })).toBe(
        false,
      );
      expect(requiresApproval(command, {})).toBe(false);
      expect(requiresApproval(command, undefined)).toBe(false);
    }
  });

  it('always asks for commands that need approval', () => {
    expect(requiresApproval('chia_createOffer', {})).toBe(true);
    expect(requiresApproval('chia_getAddress', {})).toBe(false);
  });
});
