import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    getCats: vi.fn(),
    getDerivations: vi.fn(),
    getNfts: vi.fn(),
    getToken: vi.fn(),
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

const XCH_RECORD = { asset_id: null, balance: 5000, selectable_balance: 4000 };
const CAT_RECORDS = [
  // Too large for a JavaScript number, so the wallet sends a string.
  {
    asset_id: HELD,
    visible: true,
    balance: '18446744073709551616',
    selectable_balance: 250,
  },
  { asset_id: SPENT, visible: true, balance: 0, selectable_balance: 0 },
  { asset_id: HIDDEN, visible: false, balance: 70, selectable_balance: 70 },
];

const context = {
  promptIfEnabled: () => Promise.resolve(true),
  isReadOnly: true,
};

it.each([
  [
    'chip0002_getPublicKeys',
    undefined,
    mocks.commands.getDerivations,
    { derivations: [] },
  ],
  ['chia_getNfts', {}, mocks.commands.getNfts, { nfts: [] }],
] as const)(
  '%s uses the documented first page unless overridden',
  async (method, params, query, result) => {
    query.mockResolvedValue(result);
    await handleCommand(method, params, context);
    expect(query).toHaveBeenLastCalledWith(
      expect.objectContaining({ offset: 0, limit: 10 }),
    );
    await handleCommand(method, { offset: 10, limit: 5 }, context);
    expect(query).toHaveBeenLastCalledWith(
      expect.objectContaining({ offset: 10, limit: 5 }),
    );
  },
);

function getBalances(params: unknown) {
  return handleCommand('chia_getWalletBalances', params, context);
}

describe('chia_getWalletBalances', () => {
  beforeEach(() => {
    vi.resetAllMocks();

    // The wallet's record of each asset it has seen, or null for one it hasn't.
    mocks.commands.getToken.mockImplementation(
      ({ asset_id }: { asset_id: string | null }) =>
        Promise.resolve({
          token:
            asset_id === null
              ? XCH_RECORD
              : (CAT_RECORDS.find((cat) => cat.asset_id === asset_id) ?? null),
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
    expect(mocks.commands.getToken).toHaveBeenCalledWith({ asset_id: null });
  });

  it('reports XCH even when the wallet is empty', async () => {
    mocks.commands.getToken.mockResolvedValue({
      token: { asset_id: null, balance: 0, selectable_balance: 0 },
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
    expect(mocks.commands.getToken).toHaveBeenCalledTimes(4);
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
    expect(mocks.commands.getToken).not.toHaveBeenCalled();
  });

  it('reports nothing for an empty list', async () => {
    expect(await getBalances({ assetIds: [] })).toEqual({ balances: [] });
    expect(mocks.commands.getCats).not.toHaveBeenCalled();
    expect(mocks.commands.getToken).not.toHaveBeenCalled();
  });

  it('treats the all-zero asset ID as XCH', async () => {
    expect(await getBalances({ assetIds: ['0'.repeat(64), null] })).toEqual({
      balances: [{ assetId: null, confirmed: '5000', spendable: '4000' }],
    });
  });

  it('reports zero when the wallet has no record of XCH', async () => {
    mocks.commands.getToken.mockResolvedValue({ token: null });

    expect(await getBalances({ assetIds: [null] })).toEqual({
      balances: [{ assetId: null, confirmed: '0', spendable: '0' }],
    });
  });

  it('passes on a failure to read the wallet', async () => {
    mocks.commands.getCats.mockRejectedValue({ kind: 'unauthorized' });
    await expect(getBalances({})).rejects.toEqual({ kind: 'unauthorized' });

    mocks.commands.getToken.mockRejectedValue({ kind: 'unauthorized' });
    await expect(getBalances({ assetIds: [HELD] })).rejects.toEqual({
      kind: 'unauthorized',
    });
  });

  it('rejects an asset ID that is not a 32 byte hex string', async () => {
    await expect(getBalances({ assetIds: ['xch'] })).rejects.toThrow(
      'Invalid asset ID: xch',
    );
    expect(mocks.commands.getToken).not.toHaveBeenCalled();
  });

  it('answers without asking the user', () => {
    expect(walletConnectCommands.chia_getWalletBalances.confirm).toBe(false);
  });
});
