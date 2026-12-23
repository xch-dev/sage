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
import ImportWatchWallet from './ImportWatchWallet';

const host = vi.hoisted(() => ({
  importWatchWallet: vi.fn(),
  addError: vi.fn(),
  setWallet: vi.fn(),
}));

vi.mock('@/bindings', () => ({
  commands: {
    importWatchWallet: host.importWatchWallet,
    getWallet: async () => ({ wallet: 'the new wallet' }),
  },
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: host.addError }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ setWallet: host.setWallet }),
}));
vi.mock('@/state', () => ({ fetchState: vi.fn() }));
vi.mock('@/components/SafeAreaView', () => ({
  default: ({ children }: { children: React.ReactNode }) => children,
}));
vi.mock('@/components/EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('@/components/Header', () => ({ default: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

async function submit() {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <Routes>
          <Route path='/' element={<ImportWatchWallet />} />
          <Route path='/wallet' element={<div>Wallet page</div>} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
  fireEvent.change(screen.getByLabelText('Addresses'), {
    target: { value: ' txch1a, txch1b\ntxch1c ' },
  });
  fireEvent.change(screen.getByRole('textbox', { name: /name/i }), {
    target: { value: ' Till ' },
  });
  const button = screen.getByRole('button', { name: 'Add Wallet' });
  await waitFor(() => expect(button.hasAttribute('disabled')).toBe(false));
  fireEvent.click(button);
}

it('watches every address, then opens the wallet', async () => {
  host.importWatchWallet.mockResolvedValue({});
  await submit();

  await screen.findByText('Wallet page');
  expect(host.importWatchWallet).toHaveBeenCalledExactlyOnceWith({
    name: 'Till',
    addresses: ['txch1a', 'txch1b', 'txch1c'],
    emoji: null,
  });
  expect(host.setWallet).toHaveBeenCalledWith('the new wallet');
});

it("says why it couldn't be added, and stays to fix it", async () => {
  const error = { kind: 'api', reason: 'Invalid address' };
  host.importWatchWallet.mockRejectedValue(error);
  await submit();

  await waitFor(() => expect(host.addError).toHaveBeenCalledWith(error));
  expect(screen.queryByText('Wallet page')).toBeNull();
  expect(
    screen.getByRole('button', { name: 'Add Wallet' }).hasAttribute('disabled'),
  ).toBe(false);
});
