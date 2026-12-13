// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { toast } from 'react-toastify';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { WalletCard } from './WalletCard';

const { deleteWallet, promptIfEnabled, addError } = vi.hoisted(() => ({
  deleteWallet: vi.fn(),
  promptIfEnabled: vi.fn(),
  addError: vi.fn(),
}));
vi.mock('react-toastify', () => ({
  toast: { success: vi.fn(), warning: vi.fn() },
}));
vi.mock('@/bindings', () => ({ commands: { deleteWallet } }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled }),
}));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => ({}) }));
vi.mock('@/state', () => ({}));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('./EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('./dialogs/ResyncDialog', () => ({ ResyncDialog: () => null }));
vi.mock('./dialogs/MigrationDialog', () => ({ MigrationDialog: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.resetAllMocks();
});

async function openDelete() {
  const info = {
    name: 'Disposable',
    fingerprint: 1,
    kind: 'bls' as const,
    network_id: 'testnet11',
    emoji: null,
  };
  const setWallets = vi.fn();
  render(
    <MemoryRouter>
      <I18nProvider i18n={i18n}>
        <WalletCard
          info={info}
          keyInfo={{
            fingerprint: 1,
            kind: 'bls',
            public_key: '',
            has_secrets: true,
          }}
          wallets={[info]}
          setWallets={setWallets}
        />
      </I18nProvider>
    </MemoryRouter>,
  );
  fireEvent.keyDown(
    screen.getByRole('button', { name: 'Wallet options for Disposable' }),
    { key: 'Enter' },
  );
  fireEvent.click(
    await screen.findByRole('menuitem', { name: 'Delete Wallet' }),
  );
  const confirm = await screen.findByRole('button', { name: 'Delete Wallet' });
  expect(screen.getByRole('switch').getAttribute('aria-checked')).toBe('true');
  return { confirm, setWallets };
}

it('keeps the wallet and local data when authentication is declined', async () => {
  localStorage.setItem('xchandles-owned-refresh-1-txch', '123');
  promptIfEnabled.mockResolvedValue(false);
  const { confirm, setWallets } = await openDelete();
  fireEvent.click(confirm);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(deleteWallet).not.toHaveBeenCalled();
  expect(setWallets).not.toHaveBeenCalled();
  expect(localStorage.getItem('xchandles-owned-refresh-1-txch')).toBe('123');
});

it('respects key retention and clears only the deleted wallet’s refresh times', async () => {
  localStorage.setItem('xchandles-owned-refresh-1-txch', '123');
  localStorage.setItem('xchandles-owned-refresh-10-txch', '456');
  promptIfEnabled.mockResolvedValue(true);
  const { confirm, setWallets } = await openDelete();
  fireEvent.click(screen.getByRole('switch'));
  fireEvent.click(confirm);
  await waitFor(() => expect(setWallets).toHaveBeenCalledWith([]));
  expect(deleteWallet).toHaveBeenCalledWith({
    fingerprint: 1,
    delete_keys: false,
  });
  expect(localStorage.getItem('xchandles-owned-refresh-1-txch')).toBeNull();
  expect(localStorage.getItem('xchandles-owned-refresh-10-txch')).toBe('456');
});

it('requests key removal by default and keeps the card on backend failure', async () => {
  promptIfEnabled.mockResolvedValue(true);
  const error = { kind: 'internal', reason: 'Deletion failed' };
  deleteWallet.mockRejectedValue(error);
  const { confirm, setWallets } = await openDelete();
  fireEvent.click(confirm);
  await waitFor(() => expect(addError).toHaveBeenCalledWith(error));
  expect(deleteWallet).toHaveBeenCalledWith({
    fingerprint: 1,
    delete_keys: true,
  });
  expect(setWallets).not.toHaveBeenCalled();
});

it('submits once and warns if the wallet is deleted but queued offers cannot be read', async () => {
  localStorage.setItem('pendingOfferUploads', 'invalid');
  localStorage.setItem('xchandles-owned-refresh-1-txch', '123');
  promptIfEnabled.mockResolvedValue(true);
  let finish!: () => void;
  deleteWallet.mockReturnValue(
    new Promise<void>((resolve) => {
      finish = resolve;
    }),
  );
  const { confirm, setWallets } = await openDelete();
  fireEvent.click(confirm);
  await waitFor(() => expect(deleteWallet).toHaveBeenCalledOnce());
  fireEvent.click(confirm);
  finish();
  await waitFor(() => expect(setWallets).toHaveBeenCalledWith([]));
  expect(deleteWallet).toHaveBeenCalledOnce();
  expect(localStorage.getItem('xchandles-owned-refresh-1-txch')).toBeNull();
  expect(toast.warning).toHaveBeenCalledOnce();
  expect(toast.success).not.toHaveBeenCalled();
  expect(localStorage.getItem('pendingOfferUploads')).toBe('invalid');
});
