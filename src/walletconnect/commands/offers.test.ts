import { i18n } from '@lingui/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  commands: {
    cancelOffer: vi.fn(),
    deleteOffer: vi.fn(),
    getOffer: vi.fn(),
    getToken: vi.fn(),
    importOffer: vi.fn(),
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
  handleCreatePartialOffer,
  handleImportOffer,
  handleTakeOffer,
} = await import('./offers');
const { parseCommand } = await import('../commands');
const { handleCommand } = await import('../handler');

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
