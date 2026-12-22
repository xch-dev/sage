// @vitest-environment jsdom

import { WalletInfo } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { WalletSwitcher } from './WalletSwitcher';

const host = vi.hoisted(() => ({
  getWallets: vi.fn(),
  getWallet: vi.fn(),
  getKeys: vi.fn(),
  login: vi.fn(),
  logout: vi.fn(),
}));

vi.mock('@/bindings', () => ({ commands: host }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));
vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ setWallet: vi.fn(), setIsSwitching: vi.fn() }),
}));
vi.mock('@/state', () => ({
  clearState: vi.fn(),
  loginAndUpdateState: host.login,
  logoutAndUpdateState: host.logout,
}));
vi.mock('@/components/dialogs/MigrationDialog', () => ({
  MigrationDialog: () => null,
}));

const wallet = (name: string, fingerprint: number): WalletInfo => ({
  name,
  fingerprint,
  kind: 'bls',
  network_id: 'testnet11',
  emoji: null,
});
const spending = wallet('Spending', 111);
const savings = wallet('Savings', 222);

i18n.loadAndActivate({ locale: 'en', messages: {} });

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    },
  );
  Element.prototype.scrollIntoView = vi.fn();
  host.getWallets.mockResolvedValue({ wallets: [spending, savings] });
  host.getWallet.mockResolvedValue({ wallet: savings });
  host.getKeys.mockResolvedValue({
    keys: [
      { fingerprint: 111, has_secrets: true },
      { fingerprint: 222, has_secrets: false },
    ],
  });
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

async function open() {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={['/nfts']}>
        <WalletSwitcher wallet={spending} />
        <Routes>
          <Route path='/wallet' element={<div>Wallet page</div>} />
          <Route path='/add' element={<div>Add page</div>} />
          <Route path='/' element={<div>Wallet list</div>} />
          <Route path='*' element={null} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
  fireEvent.click(
    screen.getByRole('button', { name: 'Switch wallet. Spending is open.' }),
  );
  await screen.findByRole('option', { name: /Savings/ });
}

it('marks the open wallet and the kind of the others', async () => {
  await open();
  expect(
    screen.getByRole('option', { name: /Spending.*Open now/ }),
  ).toBeTruthy();
  expect(
    await screen.findByRole('option', { name: /Savings.*Cold/ }),
  ).toBeTruthy();
});

it('finds a wallet by part of its name or fingerprint', async () => {
  await open();
  const search = screen.getByPlaceholderText('Find a wallet');
  fireEvent.change(search, { target: { value: 'avin' } });
  await waitFor(() =>
    expect(screen.queryByRole('option', { name: /Spending/ })).toBeNull(),
  );
  expect(screen.getByRole('option', { name: /Savings/ })).toBeTruthy();

  fireEvent.change(search, { target: { value: '111' } });
  await screen.findByRole('option', { name: /Spending/ });
  expect(screen.queryByRole('option', { name: /Savings/ })).toBeNull();
});

it('opens the wallet that is picked', async () => {
  await open();
  fireEvent.click(screen.getByRole('option', { name: /Savings/ }));
  await waitFor(() => expect(host.login).toHaveBeenCalledWith(222));
  await screen.findByText('Wallet page');
});

it('closes the open wallet before adding another', async () => {
  await open();
  fireEvent.click(screen.getByRole('button', { name: 'Add wallet' }));
  await screen.findByText('Add page');
  expect(host.logout).toHaveBeenCalledOnce();
});
