import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    bulkMintNfts: vi.fn(),
    getAssetBalance: vi.fn(),
    getCats: vi.fn(),
    sendCat: vi.fn(),
    sendXch: vi.fn(),
  },
}));

vi.mock('@/bindings', () => ({
  commands: mocks.commands,
  events: { syncEvent: { listen: vi.fn() } },
}));

const { walletConnectCommands } = await import('../commands');
const { handleCommand } = await import('../handler');

const HELD = 'a'.repeat(64);
const SPENT = 'b'.repeat(64);
const UNKNOWN = 'c'.repeat(64);
const HIDDEN = 'd'.repeat(64);

// The wallet's balance of each asset, keyed by asset ID, with '' for XCH.
// `spendable` is the unlocked total, which leaves out the coins of expired
// partial offers, unlike the `selectable_balance` of the asset's record.
const BALANCES: Record<
  string,
  { confirmed: string | number; spendable: number }
> = {
  '': { confirmed: 5000, spendable: 4000 },
  // Too large for a JavaScript number, so the wallet sends a string.
  [HELD]: { confirmed: '18446744073709551616', spendable: 250 },
  [SPENT]: { confirmed: 0, spendable: 0 },
  [HIDDEN]: { confirmed: 70, spendable: 70 },
};
const CAT_RECORDS = [
  {
    asset_id: HELD,
    visible: true,
    balance: '18446744073709551616',
    selectable_balance: 300,
  },
  { asset_id: SPENT, visible: true, balance: 0, selectable_balance: 0 },
  { asset_id: HIDDEN, visible: false, balance: 70, selectable_balance: 70 },
];

const context = {
  promptIfEnabled: () => Promise.resolve(true),
  isReadOnly: true,
};

function getBalances(params: unknown) {
  return handleCommand('chia_getWalletBalances', params, context);
}

describe('chia_getWalletBalances', () => {
  beforeEach(() => {
    vi.resetAllMocks();

    // Zero for an asset the wallet has never seen.
    mocks.commands.getAssetBalance.mockImplementation(
      ({ assetId }: { assetId: string | null }) =>
        Promise.resolve({
          spendableCoinCount: 0,
          ...(BALANCES[assetId ?? ''] ?? { confirmed: 0, spendable: 0 }),
        }),
    );
    mocks.commands.getCats.mockResolvedValue({ cats: CAT_RECORDS });
  });

  it('reports XCH and every visible CAT the wallet holds when no asset is named', async () => {
    expect(await getBalances({})).toEqual({
      balances: [
        { assetId: null, confirmed: '5000', spendable: '4000' },
        {
          assetId: HELD,
          confirmed: '18446744073709551616',
          spendable: '250',
        },
      ],
    });
    expect(mocks.commands.getAssetBalance).toHaveBeenCalledWith({
      type: null,
      assetId: null,
    });
    expect(mocks.commands.getAssetBalance).toHaveBeenCalledWith({
      type: 'cat',
      assetId: HELD,
    });
  });

  it('reports the unlocked total as spendable, not the selectable one', async () => {
    // The CAT record counts a coin of an expired partial offer as selectable,
    // but a WalletConnect request can't reclaim it.
    expect(await getBalances({ assetIds: [HELD] })).toEqual({
      balances: [
        {
          assetId: HELD,
          confirmed: '18446744073709551616',
          spendable: '250',
        },
      ],
    });
  });

  it('reports XCH even when the wallet is empty', async () => {
    mocks.commands.getAssetBalance.mockResolvedValue({
      confirmed: 0,
      spendable: 0,
      spendableCoinCount: 0,
    });
    mocks.commands.getCats.mockResolvedValue({ cats: [] });

    expect(await getBalances({})).toEqual({
      balances: [{ assetId: null, confirmed: '0', spendable: '0' }],
    });
  });

  it('keeps a CAT whose coins are all locked', async () => {
    mocks.commands.getCats.mockResolvedValue({
      cats: [
        { asset_id: HELD, visible: true, balance: 300, selectable_balance: 0 },
      ],
    });
    mocks.commands.getAssetBalance.mockImplementation(
      ({ assetId }: { assetId: string | null }) =>
        Promise.resolve(
          assetId === null
            ? { confirmed: 5000, spendable: 4000, spendableCoinCount: 1 }
            : { confirmed: 300, spendable: 0, spendableCoinCount: 0 },
        ),
    );

    expect(await getBalances({})).toMatchObject({
      balances: [
        { assetId: null },
        { assetId: HELD, confirmed: '300', spendable: '0' },
      ],
    });
  });

  it('reports each named asset once, in order, with zero for what the wallet lacks', async () => {
    expect(
      await getBalances({
        assetIds: [UNKNOWN, `0x${HELD.toUpperCase()}`, null, SPENT, HELD],
      }),
    ).toEqual({
      balances: [
        { assetId: UNKNOWN, confirmed: '0', spendable: '0' },
        {
          assetId: HELD,
          confirmed: '18446744073709551616',
          spendable: '250',
        },
        { assetId: null, confirmed: '5000', spendable: '4000' },
        { assetId: SPENT, confirmed: '0', spendable: '0' },
      ],
    });
    // Only the named assets are read, not every CAT in the wallet.
    expect(mocks.commands.getCats).not.toHaveBeenCalled();
    expect(mocks.commands.getAssetBalance).toHaveBeenCalledTimes(4);
  });

  it('reports a hidden CAT when the dapp names it', async () => {
    expect(await getBalances({ assetIds: [HIDDEN] })).toEqual({
      balances: [{ assetId: HIDDEN, confirmed: '70', spendable: '70' }],
    });
  });

  it('accepts surrounding whitespace in an asset ID', async () => {
    expect(await getBalances({ assetIds: [` ${HELD}\n`] })).toMatchObject({
      balances: [{ assetId: HELD, confirmed: '18446744073709551616' }],
    });
  });

  it('treats a null list like a missing one', async () => {
    expect(await getBalances({ assetIds: null })).toEqual(
      await getBalances({}),
    );
  });

  it('rejects more than 100 asset IDs', async () => {
    await expect(
      getBalances({ assetIds: Array.from({ length: 101 }, () => HELD) }),
    ).rejects.toThrow();
    expect(mocks.commands.getAssetBalance).not.toHaveBeenCalled();
  });

  it('reports nothing for an empty list', async () => {
    expect(await getBalances({ assetIds: [] })).toEqual({ balances: [] });
    expect(mocks.commands.getCats).not.toHaveBeenCalled();
    expect(mocks.commands.getAssetBalance).not.toHaveBeenCalled();
  });

  it('treats the all-zero asset ID as XCH', async () => {
    expect(await getBalances({ assetIds: ['0'.repeat(64), null] })).toEqual({
      balances: [{ assetId: null, confirmed: '5000', spendable: '4000' }],
    });
  });

  it('passes on a failure to read the wallet', async () => {
    mocks.commands.getCats.mockRejectedValue({ kind: 'unauthorized' });
    await expect(getBalances({})).rejects.toEqual({ kind: 'unauthorized' });

    mocks.commands.getAssetBalance.mockRejectedValue({ kind: 'unauthorized' });
    await expect(getBalances({ assetIds: [HELD] })).rejects.toEqual({
      kind: 'unauthorized',
    });
  });

  it('rejects an asset ID that is not a 32 byte hex string', async () => {
    await expect(getBalances({ assetIds: ['xch'] })).rejects.toThrow(
      'Invalid asset ID: xch',
    );
    expect(mocks.commands.getAssetBalance).not.toHaveBeenCalled();
  });

  it('answers without asking the user', () => {
    expect(walletConnectCommands.chia_getWalletBalances.confirm).toBe(false);
  });
});

// These requests run without the user reviewing the transaction's inputs, so
// they must submit automatically, which keeps coin selection from reclaiming
// the funds of expired partial offers.
describe('auto submitted requests', () => {
  const approving = {
    promptIfEnabled: () => Promise.resolve(true),
    isReadOnly: false,
  };

  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('sends XCH with auto_submit', async () => {
    mocks.commands.sendXch.mockResolvedValue({});

    await handleCommand(
      'chia_send',
      { address: 'xch1recipient', amount: 100 },
      approving,
    );

    expect(mocks.commands.sendXch).toHaveBeenCalledWith(
      expect.objectContaining({ auto_submit: true }),
    );
  });

  it('sends a CAT with auto_submit', async () => {
    mocks.commands.sendCat.mockResolvedValue({});

    await handleCommand(
      'chia_send',
      { assetId: HELD, address: 'xch1recipient', amount: 100 },
      approving,
    );

    expect(mocks.commands.sendCat).toHaveBeenCalledWith(
      expect.objectContaining({ asset_id: HELD, auto_submit: true }),
    );
  });

  it('bulk mints NFTs with auto_submit', async () => {
    mocks.commands.bulkMintNfts.mockResolvedValue({ nft_ids: ['nft1'] });

    expect(
      await handleCommand(
        'chia_bulkMintNfts',
        { did: 'did:chia:1abc', nfts: [{}] },
        approving,
      ),
    ).toEqual({ nftIds: ['nft1'] });

    expect(mocks.commands.bulkMintNfts).toHaveBeenCalledWith(
      expect.objectContaining({ auto_submit: true }),
    );
  });
});
