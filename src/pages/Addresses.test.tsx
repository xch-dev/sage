// @vitest-environment jsdom

import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import Addresses from './Addresses';

const wallet = vi.hoisted(() => ({ isVault: false, isWatchOnly: false }));

vi.mock('@/bindings', () => ({
  commands: {
    getDerivations: async () => ({
      derivations: [{ index: 0, public_key: null, address: 'txch1address' }],
      total: 1,
    }),
  },
  events: { syncEvent: { listen: async () => () => undefined } },
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/hooks/useScannerOrClipboard', () => ({
  useScannerOrClipboard: () => ({}),
}));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => wallet }));
vi.mock('@/state', () => ({
  useWalletState: () => ({ sync: { unit: { ticker: 'TXCH' } } }),
}));
vi.mock('@/components/Header', () => ({
  default: ({ children }: React.PropsWithChildren) => <div>{children}</div>,
}));
vi.mock('@/components/PasteInput', () => ({ PasteInput: () => null }));
vi.mock('@/components/ReceiveAddress', () => ({ ReceiveAddress: () => null }));
vi.mock('@/components/contacts/ContactsView', () => ({
  ContactsView: () => null,
}));
vi.mock('@/components/contacts/ResolvedHandlesView', () => ({
  ResolvedHandlesView: () => null,
}));
vi.mock('@/components/dialogs/SignMessageDialog', () => ({
  SignMessageDialog: () => null,
}));

i18n.loadAndActivate({ locale: 'en', messages: {} });

afterEach(cleanup);

async function renderPage(isVault: boolean) {
  wallet.isVault = isVault;
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Addresses />
      </MemoryRouter>
    </I18nProvider>,
  );
  await screen.findByText('Showing 1 of 1 addresses');
}

it("only offers a vault what works with addresses that aren't keys", async () => {
  await renderPage(true);
  screen.getByText(/A vault's address never changes/);
  expect(screen.queryByRole('switch')).toBeNull();
  expect(screen.queryByRole('button', { name: /^Sign message/i })).toBeNull();

  cleanup();
  await renderPage(false);
  screen.getByText('Fresh Address');
  screen.getByRole('switch');
  expect(
    screen.getAllByRole('button', { name: /^Sign message/i }),
  ).toHaveLength(2);
});
