import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    getAssetBalance: vi.fn(),
    getAssetCoins: vi.fn(),
  },
}));

vi.mock('@/bindings', () => ({
  commands: mocks.commands,
  events: { syncEvent: { listen: vi.fn() } },
}));

const { handleGetAssetBalance } = await import('./chip0002');
const { parseCommand } = await import('../commands');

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
