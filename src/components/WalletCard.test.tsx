// @vitest-environment jsdom

import type { KeyInfo, WalletInfo } from '@/bindings';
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
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { WalletCard } from './WalletCard';

const { deleteWallet, promptIfEnabled, addError, login, setWallet } =
  vi.hoisted(() => ({
    deleteWallet: vi.fn(),
    promptIfEnabled: vi.fn(),
    addError: vi.fn(),
    login: vi.fn(),
    setWallet: vi.fn(),
  }));
vi.mock('react-toastify', () => ({
  toast: { success: vi.fn(), warning: vi.fn() },
}));
vi.mock('@/bindings', () => ({
  commands: { deleteWallet, getWallet: async () => ({ wallet: 'opened' }) },
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ setWallet }),
}));
vi.mock('@/state', () => ({ loginAndUpdateState: login }));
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

const key: KeyInfo = {
  fingerprint: 1,
  kind: 'bls',
  public_key: '',
  has_secrets: true,
  used_by: [1],
};

async function openDelete(
  state: 'loaded' | 'loading' | 'watch' | 'vault' | 'missing' = 'loaded',
  usedBy: number[] = [1],
) {
  const info: WalletInfo = {
    name: 'Disposable',
    fingerprint: 1,
    kind:
      state === 'watch'
        ? { watch: { addresses: ['dummy'] } }
        : state === 'vault'
          ? { vault: { vault_id: 'vault1a', launcher_id: '00', keys: [2] } }
          : 'bls',
    network_id: 'testnet11',
    emoji: null,
  };
  const setWallets = vi.fn();
  const card = (keyInfo: KeyInfo | null | undefined) => (
    <MemoryRouter>
      <I18nProvider i18n={i18n}>
        <WalletCard
          info={info}
          keyInfo={keyInfo}
          wallets={[info]}
          setWallets={setWallets}
        />
      </I18nProvider>
    </MemoryRouter>
  );
  const { rerender } = render(
    card(
      state === 'loading'
        ? undefined
        : state === 'loaded'
          ? { ...key, used_by: usedBy }
          : null,
    ),
  );
  fireEvent.keyDown(
    screen.getByRole('button', { name: 'Wallet options for Disposable' }),
    { key: 'Enter' },
  );
  fireEvent.click(
    await screen.findByRole('menuitem', { name: 'Delete Wallet' }),
  );
  const confirm = await screen.findByRole('button', { name: 'Delete Wallet' });
  return { confirm, setWallets, loadKey: () => rerender(card(key)) };
}

it.each([
  ['Keys on this device', 'bls', key, null],
  ['Keys kept elsewhere', 'bls', { ...key, has_secrets: false }, 'Cold'],
  ['2 addresses', { watch: { addresses: ['a', 'b'] } }, null, 'Watch Only'],
  ['Keys on this device', { vault: { keys: [2] } }, null, 'Vault'],
  ['Keys kept elsewhere', { vault: { keys: [] } }, null, 'Vault'],
  [null, 'bls', undefined, null],
] as const)(
  'says %j and opens when clicked',
  async (hint, kind, keyInfo, badge) => {
    const info = {
      name: 'Disposable',
      fingerprint: 7,
      kind,
      network_id: 'testnet11',
      emoji: null,
    } as unknown as WalletInfo;
    render(
      <MemoryRouter>
        <I18nProvider i18n={i18n}>
          <Routes>
            <Route
              path='/'
              element={
                <WalletCard
                  info={info}
                  keyInfo={keyInfo}
                  wallets={[info]}
                  setWallets={vi.fn()}
                />
              }
            />
            <Route path='/wallet' element={<p>Wallet page</p>} />
          </Routes>
        </I18nProvider>
      </MemoryRouter>,
    );
    for (const text of [
      'Keys on this device',
      'Keys kept elsewhere',
      '2 addresses',
      'Cold',
      'Watch Only',
      'Vault',
    ]) {
      expect(screen.queryAllByText(text)).toHaveLength(
        text === hint || text === badge ? 1 : 0,
      );
    }

    const open = screen.getByRole('button', { name: 'Disposable' });
    // A hover background would need text colors to match in every theme.
    const card = open.closest('.bg-card')?.className;
    expect(card).toMatch(/:hover\]:border-/);
    expect(card).not.toMatch(/:hover\]:bg-/);

    fireEvent.click(open);
    expect(await screen.findByText('Wallet page')).toBeTruthy();
    expect(login).toHaveBeenCalledWith(7);
    expect(setWallet).toHaveBeenCalledWith('opened');
  },
);

it('identifies the wallet and explains deletion before the user confirms', async () => {
  await openDelete();
  const dialog = screen.getByRole('dialog');
  expect(dialog.textContent).toContain('Disposable (1)');
  expect(dialog.textContent).toContain('all networks');
  expect(dialog.textContent).toContain('Shared contacts and backups remain');
  expect(dialog.textContent).toContain(
    'does not change blockchain records or unlock funds',
  );
  expect(dialog.textContent).toContain(
    'Back up your mnemonic phrase or private key first',
  );
  expect(dialog.textContent).toContain('permanently lose access');
  expect(document.activeElement).toBe(
    screen.getByRole('button', { name: 'Cancel' }),
  );
  fireEvent.click(screen.getByRole('switch'));
  expect(dialog.textContent).toContain(
    'Its keys will stay on this device. Manage them in Settings under Security.',
  );
});

it('offers no key removal for a watch wallet', async () => {
  const { confirm } = await openDelete('watch');
  const dialog = screen.getByRole('dialog');
  expect(dialog.textContent).toContain(
    'You can watch these addresses again later',
  );
  expect(dialog.textContent).not.toContain('mnemonic');
  expect(screen.queryByRole('switch')).toBeNull();
  expect(confirm.hasAttribute('disabled')).toBe(false);
});

it('says that deleting the key of a wallet keeps it if a vault needs it', async () => {
  await openDelete();
  expect(screen.getByRole('dialog').textContent).not.toContain('is kept');
  cleanup();

  await openDelete('loaded', [1, 5]);
  const dialog = screen.getByRole('dialog');
  const keys = screen.getByRole('switch');
  expect(keys.getAttribute('aria-checked')).toBe('true');
  expect(dialog.textContent).toContain('A key that a vault uses too is kept');
  fireEvent.click(keys);
  expect(dialog.textContent).not.toContain('uses too is kept');
});

it('keeps the keys of a deleted vault unless asked, and warns about removing them', async () => {
  promptIfEnabled.mockResolvedValue(true);
  const { confirm } = await openDelete('vault');
  const dialog = screen.getByRole('dialog');
  expect(dialog.textContent).toContain("This doesn't close the vault");
  expect(dialog.textContent).toContain('vault1a');
  screen.getByRole('button', { name: 'Copy Vault ID' });
  expect(dialog.textContent).not.toContain('mnemonic');
  const keys = screen.getByRole('switch');
  expect(keys.getAttribute('aria-checked')).toBe('false');
  fireEvent.click(keys);
  expect(dialog.textContent).toContain('That includes the recovery words');
  expect(dialog.textContent).toContain('nobody can get back into the vault');
  fireEvent.click(keys);
  fireEvent.click(confirm);
  await waitFor(() =>
    expect(deleteWallet).toHaveBeenCalledWith({
      fingerprint: 1,
      delete_keys: false,
    }),
  );
});

it.each(['loading', 'missing'] as const)(
  'blocks deletion when the key is %s',
  async (state) => {
    const { confirm, loadKey } = await openDelete(state);
    expect(confirm.hasAttribute('disabled')).toBe(true);
    fireEvent.click(confirm);
    expect(promptIfEnabled).not.toHaveBeenCalled();
    expect(deleteWallet).not.toHaveBeenCalled();
    loadKey();
    expect(screen.getByRole('switch').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect(confirm.hasAttribute('disabled')).toBe(false);
  },
);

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
  expect(toast.success).toHaveBeenCalledWith('Wallet deleted from this device');
  expect(toast.warning).not.toHaveBeenCalled();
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
