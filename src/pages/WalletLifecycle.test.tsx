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
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import CreateWallet from './CreateWallet';
import { WalletSettings } from './settings/WalletSettings';

const {
  addError,
  importWallet,
  logoutAndUpdateState,
  deleteWallet,
  fetchState,
} = vi.hoisted(() => ({
  addError: vi.fn(),
  importWallet: vi.fn(),
  logoutAndUpdateState: vi.fn(),
  deleteWallet: vi.fn(),
  fetchState: vi.fn(),
}));

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/bindings', () => ({
  commands: {
    importWallet,
    deleteWallet,
    getNetworks: async () => ({ networks: [] }),
    networkConfig: async () => ({ default_network: 'testnet11' }),
    walletConfig: async () => ({ name: 'Disposable' }),
    generateMnemonic: async () => ({ mnemonic: 'dummy' }),
    getWallet: async () => ({ wallet: { fingerprint: 1 } }),
  },
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({ addError }) }));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ setWallet: vi.fn() }),
}));
vi.mock('@/contexts/SafeAreaContext', () => ({
  useInsets: () => ({ top: 0, bottom: 0 }),
}));
vi.mock('@/state', () => ({ logoutAndUpdateState, fetchState }));
vi.mock('@/components/EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/PasteInput', () => ({ PasteInput: () => null }));
vi.mock('@/components/dialogs/ResyncDialog', () => ({
  ResyncDialog: () => null,
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

function renderPage(path: string) {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path='/create' element={<CreateWallet />} />
          <Route path='/wallet' element={<div>Open wallet</div>} />
          <Route
            path='/settings/wallet'
            element={<WalletSettings fingerprint={1} />}
          />
          <Route path='/' element={<div>Wallet list</div>} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
}

it('derives the initial receive address and only opens a successfully created wallet', async () => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    },
  );
  importWallet
    .mockRejectedValueOnce({ kind: 'internal', reason: 'Failed' })
    .mockResolvedValue({});
  renderPage('/create');
  fireEvent.change(screen.getByRole('textbox'), {
    target: { value: 'Disposable' },
  });
  const submit = screen.getByRole('button', { name: 'Submit' });
  await waitFor(() => expect(submit.hasAttribute('disabled')).toBe(false));
  fireEvent.click(submit);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(fetchState).not.toHaveBeenCalled();
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({ derivation_index: 1, save_secrets: true }),
  );
  fireEvent.click(submit);
  await screen.findByText('Open wallet');
});

it('explains how to delete a wallet and returns to the list only after logout succeeds', async () => {
  logoutAndUpdateState
    .mockRejectedValueOnce(new Error('Save failed'))
    .mockResolvedValue({});
  renderPage('/settings/wallet');
  await screen.findByDisplayValue('Disposable');
  expect(screen.getByText('Delete Wallet')).toBeDefined();
  expect(screen.getByText(/three-dot menu/)).toBeDefined();
  const logout = screen.getByRole('button', { name: 'Logout' });
  fireEvent.click(logout);
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(addError).toHaveBeenCalledWith({
    kind: 'internal',
    reason: 'Save failed',
  });
  fireEvent.click(logout);
  await screen.findByText('Wallet list');
  expect(deleteWallet).not.toHaveBeenCalled();
});
