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
import { afterEach, expect, it, vi } from 'vitest';
import ImportWallet from './ImportWallet';

const { importWallet } = vi.hoisted(() => ({ importWallet: vi.fn() }));

vi.mock('@/bindings', () => ({
  commands: { importWallet, getWallet: async () => ({ wallet: null }) },
}));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ setWallet: vi.fn() }),
}));
vi.mock('@/state', () => ({ fetchState: vi.fn() }));
vi.mock('@/components/SafeAreaView', () => ({
  default: ({ children }: { children: React.ReactNode }) => children,
}));
vi.mock('@/components/EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('@/components/Header', () => ({ default: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

vi.stubGlobal(
  'ResizeObserver',
  class {
    observe = vi.fn();
    unobserve = vi.fn();
    disconnect = vi.fn();
  },
);

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

function enter(key: string) {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter>
        <ImportWallet />
      </MemoryRouter>
    </I18nProvider>,
  );
  fireEvent.change(
    screen.getByLabelText('Seed phrase, private key or public key'),
    { target: { value: key } },
  );
  fireEvent.change(screen.getByRole('textbox', { name: /name/i }), {
    target: { value: 'Imported' },
  });
}

const submit = () => screen.getByRole('button', { name: 'Add wallet' });

it('says what was pasted and imports it with the usual options', async () => {
  importWallet.mockResolvedValue({});
  enter(` ${Array(12).fill('Abandon').join('\n')} `);
  expect(screen.getByText('12-word seed phrase')).toBeTruthy();
  await waitFor(() => expect(submit().hasAttribute('disabled')).toBe(false));
  fireEvent.click(submit());

  await waitFor(() => expect(importWallet).toHaveBeenCalledOnce());
  expect(importWallet).toHaveBeenCalledWith({
    name: 'Imported',
    key: Array(12).fill('abandon').join(' '),
    derivation_index: 5000,
    hardened: true,
    unhardened: true,
    emoji: null,
  });
});

it("doesn't import a phrase with a word missing", async () => {
  enter(Array(12).fill('abandon').join(' '));
  await waitFor(() => expect(submit().hasAttribute('disabled')).toBe(false));

  const key = screen.getByLabelText('Seed phrase, private key or public key');
  fireEvent.change(key, {
    target: { value: Array(11).fill('abandon').join(' ') },
  });
  expect(screen.getByText(/^11 words so far/)).toBeTruthy();
  await waitFor(() => expect(submit().hasAttribute('disabled')).toBe(true));
  await act(async () => {
    fireEvent.submit(key);
  });
  expect(importWallet).not.toHaveBeenCalled();
});
