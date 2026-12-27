// @vitest-environment jsdom

import type { NftRecord } from '@/bindings';
import type { NftConfirmation } from './confirmations/NftConfirmation';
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

const {
  redownloadNft,
  getNft,
  getNftThumbnail,
  getWallet,
  transferNfts,
  assignNftsToDid,
  addError,
} = vi.hoisted(() => ({
  redownloadNft: vi.fn(),
  getNft: vi.fn(),
  getNftThumbnail: vi.fn(),
  getWallet: vi.fn(),
  transferNfts: vi.fn(),
  assignNftsToDid: vi.fn(),
  addError: vi.fn(),
}));
let readOnly = false;
const wallet = { fingerprint: 1, network_id: 'testnet11' };

vi.mock('@/bindings', () => ({
  commands: {
    getWallet,
    getNft,
    getNftThumbnail,
    redownloadNft,
    transferNfts,
    assignNftsToDid,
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
  useNftData: ({ page, pageSize }: { page: number; pageSize: number }) => ({
    nfts: Array.from('abcdefghijklmnopqrstuvwxyz')
      .slice((page - 1) * pageSize, page * pageSize)
      .map((launcher_id) => ({
        launcher_id,
        coin_id: 'coin-' + launcher_id,
      })),
    collections: [],
    ownerDids: [],
    minterDids: [],
    loaded: true,
    total: 26,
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
function submitDialog(value: string) {
  return function SubmitDialog({
    open,
    setOpen,
    onSubmit,
  }: {
    open: boolean;
    setOpen: (open: boolean) => void;
    onSubmit: (value: string, fee: string) => void;
  }) {
    return open ? (
      <button
        type='button'
        onClick={() => onSubmit(value, '0')}
        onKeyDown={(event) => {
          if (event.key === 'Escape') setOpen(false);
        }}
      >
        Preview
      </button>
    ) : null;
  };
}
vi.mock('./AssignNftDialog', () => ({
  AssignNftDialog: submitDialog('profile'),
}));
vi.mock('./TransferDialog', () => ({
  TransferDialog: submitDialog('recipient'),
}));
vi.mock('./FeeOnlyDialog', () => ({ FeeOnlyDialog: submitDialog('0') }));
vi.mock('./ConfirmationDialog', () => ({
  default: ({
    additionalData,
  }: {
    additionalData?: { content: React.ReactNode };
  }) => additionalData?.content ?? null,
}));
vi.mock('./confirmations/NftConfirmation', () => ({
  NftConfirmation: ({
    nfts,
    type,
    address,
    profileId,
    thumbnails,
  }: React.ComponentProps<typeof NftConfirmation>) => (
    <div
      data-testid='preview'
      data-type={type}
      data-address={address}
      data-profile={profileId}
      data-artwork={thumbnails[nfts[0].launcher_id]}
    >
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
  getNftThumbnail.mockResolvedValue({ thumbnail: null });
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
  expect(getNft).not.toHaveBeenCalled();
  expect(getNftThumbnail).not.toHaveBeenCalled();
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
    .mockResolvedValueOnce({ wallet }) // Gallery network
    .mockResolvedValueOnce({ wallet })
    .mockResolvedValue({ wallet: next });
  const { item } = await openActions('a', 'b', 'c');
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

const transactionActions = [
  {
    type: 'burn',
    label: /Burn 2/,
    prepare: transferNfts,
    request: { address: 'burn' },
  },
  {
    type: 'transfer',
    label: /Transfer 2/,
    prepare: transferNfts,
    request: { address: 'recipient' },
  },
  {
    type: 'edit',
    label: /Edit profile for 2/,
    prepare: assignNftsToDid,
    request: { did_id: 'profile' },
  },
];

it.each(transactionActions)(
  'keeps a pending $type preview fixed after Escape',
  async ({ type, label, prepare, request }) => {
    const pending = deferred();
    const artwork = deferred();
    getNftThumbnail.mockImplementation(({ nft_id }) =>
      nft_id === 'a' ? artwork.promise : { thumbnail: null },
    );
    prepare.mockReturnValueOnce(pending.promise);
    redownloadNft.mockResolvedValueOnce({}).mockRejectedValueOnce('offline');
    await openActions('a', 'b');
    fireEvent.click(menuItem(label));
    fireEvent.click(button('Preview'));
    await waitFor(() =>
      expect(prepare).toHaveBeenCalledWith(
        expect.objectContaining({ nft_ids: ['a', 'b'], ...request }),
      ),
    );
    await act(async () => {
      fireEvent.click(button('Preview'));
    });
    expect(prepare).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(button('Preview'), { key: 'Escape' });
    expect
      .soft(screen.queryByRole('status')?.textContent)
      .toContain('Preparing transaction preview');
    fireEvent.keyDown(button(/Actions for/), { key: 'Enter' });
    const action = await screen.findByRole('menuitem', { name: /Redownload/ });
    await act(async () => {
      fireEvent.click(action);
    });
    closeMenu();
    fireEvent.click(button('a'));
    await act(async () => pending.resolve({}));
    const preview = screen.getByTestId('preview');
    expect(preview.textContent).toBe('a,b');
    expect(preview.dataset.type).toBe(type);
    expect(preview.dataset.address).toBe(
      type === 'transfer' ? 'recipient' : undefined,
    );
    expect(preview.dataset.profile).toBe(
      type === 'edit' ? 'profile' : undefined,
    );
    expect(redownloadNft).not.toHaveBeenCalled();
    await act(async () => artwork.resolve({ thumbnail: 'first-artwork' }));
    expect(preview.dataset.artwork).toBe('first-artwork');
  },
);

it.each(transactionActions)(
  'allows redownload after failed $type preparation',
  async ({ label, prepare }) => {
    prepare.mockRejectedValueOnce({ kind: 'wallet', reason: 'Failed' });
    await openActions('a', 'b');
    fireEvent.click(menuItem(label));
    fireEvent.click(button('Preview'));
    await waitFor(() => expect(addError).toHaveBeenCalledOnce());
    fireEvent.keyDown(button(/Actions for 2/), { key: 'Enter' });
    fireEvent.click(
      await screen.findByRole('menuitem', { name: /Redownload/ }),
    );
    await waitFor(() => expect(redownloadNft).toHaveBeenCalledTimes(2));
  },
);

it('uses the network the gallery opened on after a settings change', async () => {
  getWallet.mockResolvedValue({ wallet: { ...wallet, network_id: 'mainnet' } });
  const { item } = await openActions('a', 'b');
  await act(async () => {
    fireEvent.click(item);
  });
  expect(redownloadNft).toHaveBeenCalledTimes(2);
  expect(addError).not.toHaveBeenCalled();
});

it('uses launcher IDs from selections on two different pages', async () => {
  await openActions('a');
  closeMenu();
  fireEvent.click(button('Go to next page'));
  expect(screen.queryByRole('button', { name: 'a' })).toBeNull();
  fireEvent.click(button('y'));
  fireEvent.keyDown(button(/Actions for 2/), { key: 'Enter' });
  fireEvent.click(await screen.findByRole('menuitem', { name: /Redownload/ }));
  await waitFor(() => expect(toast.success).toHaveBeenCalled());
  expect(redownloadNft.mock.calls).toEqual([
    [{ nft_id: 'a' }],
    [{ nft_id: 'y' }],
  ]);
});

it('blocks previews when selection IDs change without a change in count', async () => {
  await openActions('a');
  closeMenu();
  getNft.mockReturnValue(deferred().promise);
  fireEvent.click(button('b'));
  fireEvent.click(button('a'));
  fireEvent.keyDown(button(/Actions for 1/), { key: 'Enter' });
  const burn = await screen.findByRole('menuitem', { name: /Burn 1/ });
  expect(burn.getAttribute('aria-disabled')).toBe('true');
  expect(menuItem(/Add .* to offer/i).getAttribute('aria-disabled')).toBeNull();
});

it('surfaces a wallet error and stops if authorization is lost after a wallet check', async () => {
  redownloadNft.mockRejectedValueOnce({
    kind: 'unauthorized',
    reason: 'Logged out',
  });
  const { item } = await openActions('a', 'b');
  await act(async () => {
    fireEvent.click(item);
  });
  expect(addError).toHaveBeenCalledWith(
    expect.objectContaining({ kind: 'wallet' }),
  );
  expect(redownloadNft).toHaveBeenCalledTimes(1);
});

it('explains how to recover when a selected NFT is no longer available', async () => {
  getNft.mockResolvedValue({ nft: null });
  await openActions('a');
  expect(addError).toHaveBeenCalledWith(
    expect.objectContaining({
      reason: expect.stringMatching(/clear.*selection/i),
    }),
  );
});

it.each(['clearing', 'deselecting'])(
  'preserves a fresh selection of the same NFT after %s',
  async (action) => {
    const first = deferred();
    redownloadNft.mockReturnValueOnce(first.promise);
    const { item } = await openActions('a', 'b');
    fireEvent.click(item);
    closeMenu();
    if (action === 'clearing') {
      fireEvent.click(button('Toggle multi-select'));
      fireEvent.click(button('Toggle multi-select'));
    } else {
      fireEvent.click(button('a'));
    }
    fireEvent.click(button('a'));
    await act(async () => first.resolve());
    expect(button('a').getAttribute('aria-pressed')).toBe('true');
    expect(button('b').getAttribute('aria-pressed')).toBe('false');
  },
);

it('keeps the loaded records when the selection has no requests left to clear', async () => {
  const first = deferred();
  redownloadNft.mockReturnValueOnce(first.promise);
  const { item } = await openActions('a');
  fireEvent.click(item);
  closeMenu();
  fireEvent.click(button('b'));
  fireEvent.click(button('a'));
  await waitFor(() => expect(getNft).toHaveBeenLastCalledWith({ nft_id: 'b' }));
  getNft.mockClear();
  await act(async () => first.resolve());
  expect(button('b').getAttribute('aria-pressed')).toBe('true');
  expect(getNft).not.toHaveBeenCalled();
});
