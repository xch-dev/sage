// @vitest-environment jsdom
import { expect, it, vi } from 'vitest';
import { createSageClient } from './create-client';

it('asks the wallet for current token names on every call', async () => {
  const assetId = 'ab'.repeat(32);
  const input = { assetIds: [assetId, null] };
  const xch = { assetId: null, name: 'Chia', ticker: 'XCH' };
  const callHost = vi
    .fn()
    .mockResolvedValueOnce({
      results: [{ assetId, name: null, ticker: 'CAT' }, xch],
    })
    .mockResolvedValueOnce({
      results: [{ assetId, name: 'My token', ticker: 'CAT' }, xch],
    });
  const { wallet } = createSageClient({ callHost, rejectAllPending: vi.fn() });

  const before = await wallet.getTokenNames(input);
  const after = await wallet.getTokenNames(input);

  expect(callHost).toHaveBeenCalledTimes(2);
  expect(callHost).toHaveBeenCalledWith('wallet.getTokenNames', input);
  expect(before.results[0].name).toBeNull();
  expect(after.results).toEqual([
    { assetId, name: 'My token', ticker: 'CAT' },
    xch,
  ]);
});
