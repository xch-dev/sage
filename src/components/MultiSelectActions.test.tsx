// @vitest-environment jsdom

import type { NftRecord } from '@/bindings';
import type { SelectionState } from './SelectableCard';
import { NftList } from '@/pages/NftList';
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
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const { redownloadNft, getNft, getWallet, transferNfts, addError } = vi.hoisted(
  () => ({
    redownloadNft: vi.fn(),
    getNft: vi.fn(),
    getWallet: vi.fn(),
    transferNfts: vi.fn(),
    addError: vi.fn(),
  }),
);
let readOnly = false;
const wallet = { fingerprint: 1, network_id: 'testnet11' };

vi.mock('@/bindings', () => ({
  commands: {
    getWallet,
    getNft,
    getNftThumbnail: async () => ({ thumbnail: null }),
    redownloadNft,
    transferNfts,
  },
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ wallet, isTransactionDisabled: readOnly }),
}));
vi.mock('@/hooks/useOfferStateWithDefault', () => ({ default: () => [] }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/lib/fees', () => ({ feeParams: async () => ({ fee: '0' }) }));
vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: { unit: { precision: 12 }, burn_address: 'burn' },
  }),
}));
vi.mock('react-toastify', () => ({ toast: { success: vi.fn() } }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));

// Exercise the gallery's real selection state, card list and actions menu.
vi.mock('@/hooks/useIntersectionObserver', () => ({
  useIntersectionObserver: vi.fn(),
}));
vi.mock('@/hooks/useNftData', () => ({
  useNftData: () => ({
    nfts: ['a', 'b', 'c'].map((launcher_id) => ({
      launcher_id,
      coin_id: launcher_id,
    })),
    collections: [],
    ownerDids: [],
    minterDids: [],
    loaded: true,
    total: 3,
  }),
}));
vi.mock('./Header', () => ({ default: () => null }));
vi.mock('./NftPageTitle', () => ({ NftPageTitle: () => null }));
vi.mock('./ReceiveAddress', () => ({ ReceiveAddress: () => null }));
vi.mock('./ReadOnlyButton', () => ({ ReadOnlyButton: () => null }));
vi.mock('./NftGroupCard', () => ({ NftGroupCard: () => null }));
vi.mock('./NftCard', () => ({
  NftCard: ({
    nft,
    selectionState,
  }: {
    nft: NftRecord;
    selectionState: SelectionState;
  }) => (
    <button
      type='button'
      aria-pressed={selectionState?.[0]}
      onClick={() => selectionState?.[1](!selectionState[0])}
    >
      {nft.launcher_id}
    </button>
  ),
}));
vi.mock('./AssignNftDialog', () => ({ AssignNftDialog: () => null }));
vi.mock('./TransferDialog', () => ({ TransferDialog: () => null }));
vi.mock('./FeeOnlyDialog', () => ({
  FeeOnlyDialog: ({
    open,
    onSubmit,
  }: {
    open: boolean;
    onSubmit: (fee: string) => void;
  }) =>
    open ? (
      <button type='button' onClick={() => onSubmit('0')}>
        Preview
      </button>
    ) : null,
}));
vi.mock('./ConfirmationDialog', () => ({
  default: ({
    additionalData,
  }: {
    additionalData?: { content: React.ReactNode };
  }) => additionalData?.content ?? null,
}));
vi.mock('./confirmations/NftConfirmation', () => ({
  NftConfirmation: ({ nfts }: { nfts: NftRecord[] }) => (
    <div data-testid='preview'>
      {nfts.map((nft) => nft.launcher_id).join(',')}
    </div>
  ),
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });

beforeEach(() => {
  readOnly = false;
  getWallet.mockResolvedValue({ wallet });
  getNft.mockImplementation(async ({ nft_id }) => ({
    nft: { launcher_id: nft_id },
  }));
  transferNfts.mockResolvedValue({});
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

function deferred() {
  let resolve!: (value?: unknown) => void;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const menuItem = (name: RegExp) => screen.getByRole('menuitem', { name });
function closeMenu() {
  fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
}

async function openActions(...ids: string[]) {
  const { unmount } = render(
    <MemoryRouter>
      <I18nProvider i18n={i18n}>
        <NftList />
      </I18nProvider>
    </MemoryRouter>,
  );
  fireEvent.click(button('Toggle multi-select'));
  for (const id of ids) fireEvent.click(button(id));
  fireEvent.keyDown(button(/Actions for/), { key: 'Enter' });
  const item = await screen.findByRole('menuitem', { name: /Redownload/ });
  return { item, unmount };
}

it('requests the selected IDs in a read-only wallet and waits for the queue', async () => {
  readOnly = true;
  const first = deferred();
  redownloadNft.mockReturnValueOnce(first.promise);
  const { item } = await openActions('a', 'b');
  expect(redownloadNft).not.toHaveBeenCalled();
  fireEvent.click(item);
  expect(item.getAttribute('aria-disabled')).toBe('true');
  fireEvent.click(item);
  await waitFor(() => expect(redownloadNft).toHaveBeenCalledTimes(1));
  expect(toast.success).not.toHaveBeenCalled();
  await act(async () => first.resolve());
  expect(redownloadNft.mock.calls).toEqual([
    [{ nft_id: 'a' }],
    [{ nft_id: 'b' }],
  ]);
  expect(toast.success).toHaveBeenCalledWith('Redownload requested for 2 NFTs');
  expect(screen.queryByRole('button', { name: /Actions for/ })).toBeNull();
  expect(addError).not.toHaveBeenCalled();
});

it('continues after failures and reports only the first reason and the total', async () => {
  redownloadNft
    .mockRejectedValueOnce('offline')
    .mockRejectedValueOnce('other failure');
  const { item } = await openActions('a', 'b', 'c');
  fireEvent.click(item);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  const [{ reason }] = addError.mock.calls[0];
  expect(reason).toMatch(/2 of 3.*offline/);
  expect(reason).not.toContain('other failure');
  expect(toast.success).not.toHaveBeenCalled();
  closeMenu();
  expect(button('c').getAttribute('aria-pressed')).toBe('false');
});

it('blocks transactions while submitting, then allows a retry', async () => {
  const first = deferred();
  redownloadNft.mockReturnValueOnce(
    first.promise.then(() =>
      Promise.reject({ kind: 'wallet', reason: 'Unavailable' }),
    ),
  );
  const { item } = await openActions('a');
  const controls = screen.getAllByRole('menuitem').filter((i) => i !== item);
  for (const control of controls)
    expect(control.getAttribute('aria-disabled')).toBeNull();
  fireEvent.click(item);
  for (const control of controls)
    expect(control.getAttribute('aria-disabled')).toBe('true');
  await act(async () => first.resolve());
  expect(addError).toHaveBeenCalledWith({
    kind: 'wallet',
    reason: expect.stringContaining('Unavailable'),
  });
  for (const control of controls)
    expect(control.getAttribute('aria-disabled')).toBeNull();
  expect(toast.success).not.toHaveBeenCalled();
  fireEvent.click(item);
  await waitFor(() =>
    expect(toast.success).toHaveBeenCalledWith(
      'Redownload requested for 1 NFT',
    ),
  );
});

it('leaves a failed NFT and a newly selected NFT checked', async () => {
  const first = deferred();
  redownloadNft
    .mockReturnValueOnce(first.promise)
    .mockRejectedValueOnce('offline');
  const { item } = await openActions('a', 'b');
  fireEvent.click(item);
  closeMenu();
  fireEvent.click(button('c'));
  await act(async () => first.resolve());
  expect(redownloadNft.mock.calls).toEqual([
    [{ nft_id: 'a' }],
    [{ nft_id: 'b' }],
  ]);
  expect(button('a').getAttribute('aria-pressed')).toBe('false');
  expect(button('b').getAttribute('aria-pressed')).toBe('true');
  expect(button('c').getAttribute('aria-pressed')).toBe('true');
});

it('finishes a pending batch even when the selection is cleared', async () => {
  const first = deferred();
  redownloadNft.mockReturnValueOnce(first.promise);
  const { item } = await openActions('a', 'b');
  fireEvent.click(item);
  closeMenu();
  fireEvent.click(button('Toggle multi-select'));
  expect(screen.queryByRole('button', { name: /Actions for/ })).toBeNull();
  expect(screen.getByRole('status').textContent).toContain(
    'Requesting redownload for 2 NFTs',
  );
  await act(async () => first.resolve());
  expect(screen.queryByRole('status')).toBeNull();
  expect(redownloadNft.mock.calls).toEqual([
    [{ nft_id: 'a' }],
    [{ nft_id: 'b' }],
  ]);
  expect(toast.success).toHaveBeenCalledOnce();
});

it('does not preview an outdated selection after a partial redownload', async () => {
  const stale = deferred();
  const current = deferred();
  getNft
    .mockResolvedValueOnce({ nft: { launcher_id: 'a' } })
    .mockReturnValueOnce(stale.promise)
    .mockReturnValueOnce(current.promise);
  redownloadNft.mockResolvedValueOnce({}).mockRejectedValueOnce('offline');
  const { item } = await openActions('a', 'b');
  expect(menuItem(/Burn 2/).getAttribute('aria-disabled')).toBe('true');
  expect(item.getAttribute('aria-disabled')).toBeNull();
  fireEvent.click(item);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(getNft).toHaveBeenLastCalledWith({ nft_id: 'b' });
  expect(menuItem(/Burn 1/).getAttribute('aria-disabled')).toBe('true');
  await act(async () => current.resolve({ nft: { launcher_id: 'b' } }));
  await act(async () => stale.resolve({ nft: { launcher_id: 'a' } }));
  fireEvent.click(menuItem(/Burn 1/));
  fireEvent.click(button('Preview'));
  const preview = await screen.findByTestId('preview');
  expect(transferNfts).toHaveBeenCalledWith(
    expect.objectContaining({ nft_ids: ['b'] }),
  );
  expect(preview.textContent).toBe('b');
});

it.each([
  null,
  { ...wallet, fingerprint: 2 },
  { ...wallet, network_id: 'mainnet' },
])('stops when the backend wallet changes to %j', async (next) => {
  getWallet
    .mockResolvedValueOnce({ wallet })
    .mockResolvedValue({ wallet: next });
  const { item } = await openActions('a', 'b');
  fireEvent.click(item);
  await waitFor(() => expect(redownloadNft).toHaveBeenCalled());
  expect(redownloadNft.mock.calls).toEqual([[{ nft_id: 'a' }]]);
  expect(addError).toHaveBeenCalledOnce();
  expect(toast.success).not.toHaveBeenCalled();
});

it('stops submitting requests when the wallet view is closed', async () => {
  const first = deferred();
  redownloadNft.mockReturnValueOnce(first.promise);
  const { item, unmount } = await openActions('a', 'b');
  fireEvent.click(item);
  await waitFor(() => expect(redownloadNft).toHaveBeenCalledTimes(1));
  unmount();
  await act(async () => first.resolve());
  expect(redownloadNft).toHaveBeenCalledTimes(1);
  expect(toast.success).not.toHaveBeenCalled();
});
