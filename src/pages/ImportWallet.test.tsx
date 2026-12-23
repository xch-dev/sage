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

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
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
    screen.getByLabelText('Seed Phrase, Private Key, or Public Key'),
    { target: { value: key } },
  );
  fireEvent.change(screen.getByRole('textbox', { name: /name/i }), {
    target: { value: 'Imported' },
  });
}

const submit = () => screen.getByRole('button', { name: 'Add Wallet' });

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

  const key = screen.getByLabelText('Seed Phrase, Private Key, or Public Key');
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

it('imports with the chosen number of addresses and key types', async () => {
  importWallet.mockResolvedValue({});
  enter(Array(12).fill('abandon').join(' '));
  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  const [addresses] = screen.getAllByDisplayValue('5000');

  fireEvent.change(addresses, { target: { value: '200001' } });
  expect(await screen.findByText(/^Enter a whole number up to/)).toBeTruthy();
  expect(submit().hasAttribute('disabled')).toBe(true);

  fireEvent.change(addresses, { target: { value: '200000' } });
  fireEvent.click(screen.getByRole('switch', { name: /^Hardened/ }));
  await waitFor(() => expect(submit().hasAttribute('disabled')).toBe(false));
  fireEvent.click(submit());

  await waitFor(() => expect(importWallet).toHaveBeenCalledOnce());
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({
      derivation_index: 200000,
      hardened: false,
      unhardened: true,
    }),
  );
});

it('sends an address to where addresses are watched', () => {
  enter(`xch1${'q'.repeat(58)}`);
  expect(
    screen.getByRole('link', { name: 'Watch it instead' }).getAttribute('href'),
  ).toBe('/import/addresses');
});
