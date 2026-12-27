import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    filterUnlockedCoins:
      vi.fn<typeof import('@/bindings').commands.filterUnlockedCoins>(),
    getAssetBalance: vi.fn(),
    getAssetCoins: vi.fn(),
  },
}));

vi.mock('@/bindings', () => ({
  commands: mocks.commands,
  events: { syncEvent: { listen: vi.fn() } },
}));

const { handleFilterUnlockedCoins, handleGetAssetBalance } =
  await import('./chip0002');
const { parseCommand, walletConnectCommands } = await import('../commands');

it('describes the unlocked coin IDs exactly as the handler returns them', async () => {
  const unlocked = 'a'.repeat(64);
  const response = { coin_ids: [unlocked] };
  mocks.commands.filterUnlockedCoins.mockResolvedValue(response);
  const result = await handleFilterUnlockedCoins({
    coinNames: [unlocked, 'b'.repeat(64)],
  });
  expect(result).toEqual(response);
  expect(
    walletConnectCommands.chip0002_filterUnlockedCoins.returnType.parse(result),
  ).toEqual(response);
});

describe('chip0002_getAssetBalance', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it("answers with the wallet's own totals instead of adding up a page of coins", async () => {
    mocks.commands.getAssetBalance.mockResolvedValue({
      confirmed: 2500,
      spendable: '18446744073709551616',
      spendableCoinCount: 25,
    });

    const params = parseCommand('chip0002_getAssetBalance', {
      type: 'cat',
      assetId: 'abc',
    });

    expect(await handleGetAssetBalance(params)).toEqual({
      confirmed: '2500',
      spendable: '18446744073709551616',
      spendableCoinCount: 25,
    });
    expect(mocks.commands.getAssetBalance).toHaveBeenCalledWith({
      type: 'cat',
      assetId: 'abc',
    });
    expect(mocks.commands.getAssetCoins).not.toHaveBeenCalled();
  });
});
