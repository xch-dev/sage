// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { toast } from 'react-toastify';
import { afterEach, expect, it, vi } from 'vitest';
import { MultiSelectActions } from './MultiSelectActions';

const { redownloadNft, addError } = vi.hoisted(() => ({
  redownloadNft: vi.fn(),
  addError: vi.fn(),
}));

vi.mock('@/bindings', () => ({
  commands: { getNft: async () => ({ nft: null }), redownloadNft },
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isTransactionDisabled: true }),
}));
vi.mock('@/hooks/useOfferStateWithDefault', () => ({ default: () => [] }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/lib/features', () => ({ offersEnabled: false }));
vi.mock('@/state', () => ({ useWalletState: () => ({}) }));
vi.mock('react-toastify', () => ({ toast: { success: vi.fn() } }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('./AssignNftDialog', () => ({ AssignNftDialog: () => null }));
vi.mock('./ConfirmationDialog', () => ({ default: () => null }));
vi.mock('./confirmations/NftConfirmation', () => ({
  NftConfirmation: () => null,
}));
vi.mock('./FeeOnlyDialog', () => ({ FeeOnlyDialog: () => null }));
vi.mock('./TransferDialog', () => ({ TransferDialog: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

async function openActions(selected: string[]) {
  const onRedownloadRequested = vi.fn();
  const { unmount } = render(
    <MemoryRouter>
      <I18nProvider i18n={i18n}>
        <MultiSelectActions
          selected={selected}
          onRedownloadRequested={onRedownloadRequested}
          onConfirm={vi.fn()}
        />
      </I18nProvider>
    </MemoryRouter>,
  );
  fireEvent.keyDown(screen.getByRole('button', { name: /Actions for/ }), {
    key: 'Enter',
  });
  const item = await screen.findByRole('menuitem', { name: /Redownload/ });
  return { item, onRedownloadRequested, unmount };
}

it('requests all selected IDs even in a read-only wallet and waits for the queue', async () => {
  let finish!: () => void;
  redownloadNft.mockReturnValueOnce(
    new Promise<void>((resolve) => {
      finish = resolve;
    }),
  );
  const { item, onRedownloadRequested } = await openActions([
    'first',
    'off-page',
  ]);
  expect(redownloadNft).not.toHaveBeenCalled();
  fireEvent.click(item);
  expect(item.getAttribute('aria-disabled')).toBe('true');
  fireEvent.click(item);
  expect(redownloadNft).toHaveBeenCalledTimes(1);
  expect(toast.success).not.toHaveBeenCalled();
  expect(onRedownloadRequested).not.toHaveBeenCalled();
  await act(async () => finish());
  expect(redownloadNft.mock.calls).toEqual([
    [{ nft_id: 'first' }],
    [{ nft_id: 'off-page' }],
  ]);
  expect(onRedownloadRequested).toHaveBeenCalledWith(
    new Set(['first', 'off-page']),
  );
  expect(toast.success).toHaveBeenCalledWith('Redownload requested for 2 NFTs');
  expect(addError).not.toHaveBeenCalled();
});

it('continues after failures and reports one error, leaving failed NFTs for retry', async () => {
  redownloadNft
    .mockRejectedValueOnce('offline')
    .mockRejectedValueOnce('offline');
  const { item, onRedownloadRequested } = await openActions(['a', 'b', 'c']);
  fireEvent.click(item);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(addError).toHaveBeenCalledWith(
    expect.objectContaining({
      reason: expect.stringMatching(/2 of 3.*offline/),
    }),
  );
  expect(onRedownloadRequested).toHaveBeenCalledWith(new Set(['c']));
  expect(toast.success).not.toHaveBeenCalled();
});

it('keeps a failed request selected and allows a retry', async () => {
  redownloadNft.mockRejectedValueOnce({
    kind: 'wallet',
    reason: 'Unavailable',
  });
  const { item, onRedownloadRequested } = await openActions(['a']);
  fireEvent.click(item);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(addError).toHaveBeenCalledWith({
    kind: 'wallet',
    reason: expect.stringContaining('Unavailable'),
  });
  expect(onRedownloadRequested).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  fireEvent.click(item);
  await waitFor(() =>
    expect(onRedownloadRequested).toHaveBeenCalledWith(new Set(['a'])),
  );
  expect(toast.success).toHaveBeenCalledWith('Redownload requested for 1 NFT');
});

it('does nothing for an empty selection', async () => {
  const { item } = await openActions([]);
  fireEvent.click(item);
  expect(redownloadNft).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
});

it('stops submitting requests when the wallet view is closed', async () => {
  const { item, onRedownloadRequested, unmount } = await openActions([
    'a',
    'b',
  ]);
  await act(async () => {
    fireEvent.click(item);
    unmount();
  });
  expect(redownloadNft).toHaveBeenCalledTimes(1);
  expect(onRedownloadRequested).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
});
