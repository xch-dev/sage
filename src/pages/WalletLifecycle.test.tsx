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
  within,
} from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SENSITIVE_CLIPBOARD_TIMEOUT_MS } from '@/lib/clipboard';
import CreateWallet from './CreateWallet';
import { WalletSettings } from './settings/WalletSettings';

const {
  host,
  addError,
  importWallet,
  logoutAndUpdateState,
  deleteWallet,
  fetchState,
  generateMnemonic,
  words,
} = vi.hoisted(() => ({
  host: { clipboard: '' },
  // Not a real phrase.
  words: (count: number) =>
    Array.from({ length: count }, (_, i) => `word${i + 1}`).join(' '),
  generateMnemonic: vi.fn(),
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
    generateMnemonic,
    getWallet: async () => ({ wallet: { fingerprint: 1 } }),
  },
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({
  writeText: async (text: string) => {
    host.clipboard = text;
  },
  readText: async () => host.clipboard,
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
beforeEach(() => {
  generateMnemonic.mockImplementation(
    async ({ use_24_words }: { use_24_words: boolean }) => ({
      mnemonic: words(use_24_words ? 24 : 12),
    }),
  );
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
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

/** Goes from the name to the check, and types the words it asks for. */
async function createUpToCheck(answer = (number: string) => `word${number}`) {
  fireEvent.change(screen.getByRole('textbox'), {
    target: { value: 'Disposable' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
  // The name's step has a Continue button too.
  await screen.findByRole('button', { name: 'Regenerate' });
  const written = screen.getByRole('button', { name: 'Continue' });
  await waitFor(() => expect(written.hasAttribute('disabled')).toBe(false));
  return () => {
    fireEvent.click(written);
    fireEvent.click(
      screen.getByRole('button', { name: 'Enter Three Words Instead' }),
    );
    const inputs = screen.getAllByLabelText(/^Word \d+$/);
    expect(inputs).toHaveLength(3);
    for (const input of inputs) {
      const label = document.querySelector(`label[for="${input.id}"]`);
      const number = label?.textContent?.replace('Word ', '') ?? '';
      fireEvent.change(input, { target: { value: answer(number) } });
    }
    fireEvent.click(screen.getByRole('button', { name: 'Create Wallet' }));
  };
}

it('derives the initial receive address and only opens a successfully created wallet', async () => {
  importWallet
    .mockRejectedValueOnce({ kind: 'internal', reason: 'Failed' })
    .mockResolvedValue({});
  renderPage('/create');
  const check = await createUpToCheck();
  check();
  await waitFor(() => expect(addError).toHaveBeenCalledOnce());
  expect(fetchState).not.toHaveBeenCalled();
  expect(importWallet).toHaveBeenCalledWith({
    name: 'Disposable',
    key: words(24),
    derivation_index: 1,
    save_secrets: true,
    emoji: null,
  });
  const submit = screen.getByRole('button', { name: 'Create Wallet' });
  await waitFor(() => expect(submit.hasAttribute('disabled')).toBe(false));
  fireEvent.click(submit);
  await screen.findByText('Open wallet');
});

it("doesn't create a wallet until the words match the written copy", async () => {
  renderPage('/create');
  const check = await createUpToCheck(() => 'wrong');
  check();
  expect(await screen.findAllByRole('alert')).toHaveLength(3);
  expect(importWallet).not.toHaveBeenCalled();
});

it('catches one wrong word among the right ones', async () => {
  renderPage('/create');
  let wrong = '';
  const check = await createUpToCheck((number) => {
    wrong ||= number;
    return number === wrong ? 'typo' : `word${number}`;
  });
  check();
  expect(await screen.findAllByRole('alert')).toHaveLength(1);
  expect(document.activeElement).toBe(screen.getByLabelText(`Word ${wrong}`));
  expect(importWallet).not.toHaveBeenCalled();
});

it('blocks cold wallet verification while replacement words are pending', async () => {
  importWallet.mockResolvedValue({});
  renderPage('/create');
  const check = await createUpToCheck((number) => `other${number}`);
  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Save Seed Phrase' }));
  let finish!: (value: { mnemonic: string }) => void;
  generateMnemonic.mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  fireEvent.click(screen.getByRole('button', { name: 'Regenerate' }));
  expect(screen.queryByText('word1')).toBeNull();
  expect(
    screen.getByRole('button', { name: 'Continue' }).hasAttribute('disabled'),
  ).toBe(true);
  expect(importWallet).not.toHaveBeenCalled();
  const other = words(24).replace(/word/g, 'other');
  await act(async () => finish({ mnemonic: other }));
  check();
  const dialog = await screen.findByRole('dialog', {
    name: 'Create a cold wallet?',
  });
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Create Wallet' }),
  );
  await screen.findByText('Open wallet');
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({ key: other, save_secrets: false }),
  );
});

it('makes the wallet from the words that replaced the first ones', async () => {
  importWallet.mockResolvedValue({});
  renderPage('/create');
  const other = words(24).replace(/word/g, 'other');
  const check = await createUpToCheck((number) => `other${number}`);
  generateMnemonic.mockResolvedValue({ mnemonic: other });
  fireEvent.click(screen.getByRole('button', { name: 'Regenerate' }));
  expect(await screen.findByText('other1')).toBeTruthy();
  expect(screen.queryByText('word1')).toBeNull();
  check();
  await screen.findByText('Open wallet');
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({ key: other }),
  );
});

it('clears the copied seed phrase from the clipboard after a while', async () => {
  renderPage('/create');
  await createUpToCheck();
  vi.useFakeTimers();
  try {
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await act(async () => undefined);
    expect(host.clipboard).toBe(words(24));
    await act(() =>
      vi.advanceTimersByTimeAsync(SENSITIVE_CLIPBOARD_TIMEOUT_MS),
    );
    expect(host.clipboard).toBe('');
  } finally {
    vi.useRealTimers();
  }
});

it("doesn't say that different words are copied too", async () => {
  renderPage('/create');
  await createUpToCheck();
  fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
  expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();

  generateMnemonic.mockResolvedValue({
    mnemonic: words(24).replace(/word/g, 'other'),
  });
  fireEvent.click(screen.getByRole('button', { name: 'Regenerate' }));
  await screen.findByText('other1');
  expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy();
});

it.each([
  ['the phrase', words(24)],
  [
    'different spacing and case',
    ` ${words(24).replace(/ /g, '\n').toUpperCase()} `,
  ],
])('accepts the whole seed phrase, with %s', async (_, phrase) => {
  importWallet.mockResolvedValue({});
  renderPage('/create');
  await createUpToCheck();
  fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
  const field = screen.getByLabelText('Seed Phrase');
  const create = screen.getByRole('button', { name: 'Create Wallet' });
  expect(create.hasAttribute('disabled')).toBe(true);

  fireEvent.change(field, { target: { value: phrase } });
  fireEvent.click(create);
  await screen.findByText('Open wallet');
  expect(importWallet).toHaveBeenCalledOnce();
});

it.each([
  ['one wrong word', words(24).replace('word13', 'typo')],
  ['a missing word', words(23)],
])('refuses a seed phrase with %s', async (_, phrase) => {
  renderPage('/create');
  await createUpToCheck();
  fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
  const field = screen.getByLabelText('Seed Phrase');
  fireEvent.change(field, { target: { value: phrase } });
  fireEvent.click(screen.getByRole('button', { name: 'Create Wallet' }));

  expect((await screen.findByRole('alert')).textContent).toBe(
    "That doesn't match your seed phrase.",
  );
  expect(document.activeElement).toBe(field);
  expect(importWallet).not.toHaveBeenCalled();
});

it('replaces the words when their number changes', async () => {
  importWallet.mockResolvedValue({});
  renderPage('/create');
  const check = await createUpToCheck();
  expect(screen.getByText('word24')).toBeTruthy();

  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Use 24 Words' }));
  // The old words are gone right away, so they can't be written down by mistake.
  const written = screen.getByRole('button', { name: 'Continue' });
  expect(written.hasAttribute('disabled')).toBe(true);
  expect(screen.queryByText('word1')).toBeNull();

  await waitFor(() => expect(written.hasAttribute('disabled')).toBe(false));
  expect(screen.getByText('word12')).toBeTruthy();
  expect(screen.queryByText('word13')).toBeNull();
  expect(generateMnemonic).toHaveBeenLastCalledWith({ use_24_words: false });
  check();
  await screen.findByText('Open wallet');
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({ key: words(12) }),
  );
});

it('asks first before making a wallet whose words are not kept', async () => {
  importWallet.mockResolvedValue({});
  renderPage('/create');
  const check = await createUpToCheck();
  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Save Seed Phrase' }));
  check();
  const dialog = await screen.findByRole('dialog', {
    name: 'Create a cold wallet?',
  });
  expect(importWallet).not.toHaveBeenCalled();
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Create Wallet' }),
  );
  await screen.findByText('Open wallet');
  expect(importWallet).toHaveBeenCalledWith(
    expect.objectContaining({ save_secrets: false }),
  );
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
