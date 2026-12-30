// @vitest-environment jsdom

import { FoundVault, VaultInfo } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import CreateVault from './CreateVault';
import ImportVault from './ImportVault';
import ImportWallet from './ImportWallet';
import NewVault from './NewVault';

const mocks = vi.hoisted(() => ({
  addError: vi.fn(),
  createVault: vi.fn(),
  generateMnemonic: vi.fn(),
  findVaults: vi.fn(),
  importVault: vi.fn(),
  importWallet: vi.fn(),
  getVaultPayers: vi.fn(),
  vault: { current: null as unknown },
  sync: {
    receive_address: '',
    unit: { ticker: 'TXCH', precision: 12 },
    selectable_balance: '0',
  },
}));

// Not a real phrase.
const words = Array.from({ length: 24 }, (_, i) => `word${i + 1}`).join(' ');
const otherWords = words.replace(/word/g, 'other');

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/bindings', () => ({
  commands: {
    ...mocks,
    getNetworks: async () => ({ networks: [] }),
    networkConfig: async () => ({ default_network: 'testnet11' }),
    getWallet: async () => ({ wallet: { fingerprint: 1 } }),
    getFeeRate: async () => ({
      fee_per_cost: 5,
      minimum_fee_per_cost: 5,
      tiers: [],
    }),
  },
  events: { syncEvent: { listen: async () => () => undefined } },
}));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: mocks.addError }),
}));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: async () => true }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({
    setWallet: vi.fn(),
    wallet: { fingerprint: 1, name: 'Savings', emoji: null },
    isVault: true,
  }),
}));
vi.mock('@/contexts/VaultContext', () => ({
  useVault: () => ({ vault: mocks.vault.current, refreshVault: vi.fn() }),
}));
vi.mock('@/contexts/SafeAreaContext', () => ({
  useInsets: () => ({ top: 0, bottom: 0 }),
}));
vi.mock('@/state', () => ({
  fetchState: vi.fn(),
  updateSyncStatus: vi.fn(),
  logoutAndUpdateState: vi.fn(),
  useWalletState: (select?: (state: unknown) => unknown) => {
    const state = { sync: mocks.sync };
    return select ? select(state) : state;
  },
}));
vi.mock('@/components/EmojiPicker', () => ({ EmojiPicker: () => null }));
vi.mock('@/components/Header', () => ({ default: () => null }));
vi.mock('@/components/StyledQrCode', () => ({ default: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

const payer = {
  fingerprint: 7,
  name: 'Spending',
  emoji: null,
  balance: '1000000000000',
};

const setup = {
  custody: {
    keys: [
      {
        kind: 'bls',
        key: '00',
        is_puzzle_signed: true,
        fingerprint: null,
      },
    ],
    threshold: 1,
    can_sign: false,
  },
  recovery: {
    keys: [
      {
        kind: 'bls',
        key: '01',
        is_puzzle_signed: false,
        fingerprint: null,
      },
    ],
    threshold: 1,
    can_sign: false,
  },
  recovery_wait: 43200,
} as const;

const found = (vault: Partial<FoundVault> = {}): FoundVault => ({
  vault_id: 'vault1abc',
  launcher_id: '0a',
  state: 'active',
  setup: setup as unknown as FoundVault['setup'],
  recovery: null,
  balance: '1000000000000',
  created_at: null,
  last_used_at: null,
  key_role: null,
  fingerprint: null,
  ...vault,
});

beforeEach(() => {
  mocks.generateMnemonic.mockResolvedValue({ mnemonic: words });
  mocks.getVaultPayers.mockResolvedValue({ payers: [payer] });
  mocks.sync.receive_address = '';
  mocks.vault.current = null;
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

function Location() {
  const { pathname, state } = useLocation();
  return <div>{`${pathname} ${JSON.stringify(state)}`}</div>;
}

function renderPage(path: string, state?: unknown) {
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[{ pathname: path, state }]}>
        <Routes>
          <Route path='/create/vault' element={<CreateVault />} />
          <Route path='/import' element={<ImportWallet />} />
          <Route path='/import/vault' element={<ImportVault />} />
          <Route path='/vault/new' element={<NewVault />} />
          <Route path='*' element={<Location />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const isDisabled = (name: string | RegExp) =>
  button(name).hasAttribute('disabled');

async function createUpToReview() {
  await waitFor(() => expect(mocks.getVaultPayers).toHaveBeenCalled());
  fireEvent.change(screen.getByRole('textbox', { name: 'Name' }), {
    target: { value: 'Savings' },
  });
  fireEvent.click(button('Continue'));
  await waitFor(() => expect(isDisabled('Continue')).toBe(false));
  fireEvent.click(button('Continue'));

  fireEvent.change(screen.getByRole('textbox', { name: 'Recovery Words' }), {
    target: { value: words },
  });
  fireEvent.click(button('Continue'));
}

it('requires the replacement recovery words after regeneration starts', async () => {
  renderPage('/create/vault');
  await waitFor(() => expect(mocks.getVaultPayers).toHaveBeenCalled());
  fireEvent.change(screen.getByRole('textbox', { name: 'Name' }), {
    target: { value: 'Savings' },
  });
  fireEvent.click(button('Continue'));
  await waitFor(() => expect(isDisabled('Continue')).toBe(false));
  fireEvent.click(screen.getByRole('switch', { name: 'Keep a Copy in Sage' }));
  let finish!: (value: { mnemonic: string }) => void;
  mocks.generateMnemonic.mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  fireEvent.click(button('Regenerate'));
  expect(isDisabled('Continue')).toBe(true);
  expect(screen.queryByText('word1')).toBeNull();
  finish({ mnemonic: otherWords });
  await waitFor(() => expect(isDisabled('Continue')).toBe(false));
  fireEvent.click(button('Continue'));
  fireEvent.change(screen.getByRole('textbox', { name: 'Recovery Words' }), {
    target: { value: otherWords },
  });
  mocks.createVault.mockResolvedValue({
    fee: '600000000',
    amount: '1',
    payer,
    fingerprint: 9,
  });
  fireEvent.click(button('Continue'));
  await waitFor(() =>
    expect(mocks.createVault).toHaveBeenCalledWith(
      expect.objectContaining({
        recovery_keys: [otherWords],
        save_recovery_keys: false,
        auto_submit: false,
      }),
    ),
  );
  await waitFor(() => expect(isDisabled('Create Vault')).toBe(false));
  fireEvent.click(button('Create Vault'));
  await waitFor(() =>
    expect(mocks.createVault).toHaveBeenLastCalledWith(
      expect.objectContaining({
        recovery_keys: [otherWords],
        save_recovery_keys: false,
        auto_submit: true,
      }),
    ),
  );
});

it('only creates a vault for the fee that was shown', async () => {
  mocks.createVault.mockImplementation(
    async ({ auto_submit }: { auto_submit: boolean }) => ({
      fee: '600000000',
      amount: '1',
      payer,
      fingerprint: auto_submit ? 9 : null,
    }),
  );
  renderPage('/create/vault');
  await createUpToReview();
  expect(isDisabled('Create Vault')).toBe(true);
  await screen.findByText(/0\.0006/);
  expect(mocks.createVault).toHaveBeenLastCalledWith(
    expect.objectContaining({ auto_submit: false, fee: '0', fee_per_cost: 5 }),
  );

  fireEvent.click(button('Create Vault'));
  await screen.findByText(/^\/vault\/new|Creating/).catch(() => undefined);
  expect(mocks.createVault).toHaveBeenLastCalledWith({
    name: 'Savings',
    emoji: null,
    custody_keys: [{ kind: 'new' }],
    custody_threshold: 1,
    recovery_keys: [words],
    recovery_threshold: 1,
    save_recovery_keys: true,
    recovery_wait: 43200,
    payer: payer.fingerprint,
    fee: '600000000',
    fee_per_cost: null,
    auto_submit: true,
  });
});

it("doesn't create a vault that can't be paid for", async () => {
  mocks.createVault.mockRejectedValue({ kind: 'api', reason: 'Too little' });
  renderPage('/create/vault');
  await createUpToReview();
  expect((await screen.findByRole('alert')).textContent).toBe('Too little');
  expect(isDisabled('Create Vault')).toBe(true);
});

it('asks for a wallet first if none can pay', async () => {
  mocks.getVaultPayers.mockResolvedValue({ payers: [] });
  renderPage('/create/vault');
  await screen.findByText('You need another wallet first');
});

it('warns about a short recovery wait, and refuses one under an hour', async () => {
  renderPage('/create/vault');
  fireEvent.change(await screen.findByRole('textbox', { name: 'Name' }), {
    target: { value: 'Savings' },
  });
  fireEvent.click(button(/^Advanced/));
  const wait = screen.getByRole('textbox', { name: 'Recovery Wait' });
  expect(screen.queryByRole('alert')).toBeNull();

  fireEvent.change(wait, { target: { value: '2' } });
  expect(screen.getByRole('alert').textContent).toContain('recommended');
  expect(isDisabled('Continue')).toBe(false);

  fireEvent.change(wait, { target: { value: '0.5' } });
  expect(screen.getByRole('alert').textContent).toContain('between an hour');
  expect(isDisabled('Continue')).toBe(true);
});

function find(query: string) {
  fireEvent.change(
    screen.getByRole('textbox', {
      name: 'Recovery Words, Vault ID, or Address',
    }),
    { target: { value: query } },
  );
  fireEvent.click(button('Find Vault'));
}

it('adds the vault that recovery words find, along with the words', async () => {
  mocks.findVaults.mockResolvedValue({
    vaults: [found({ key_role: 'recovery' })],
    is_complete: true,
  });
  mocks.importVault.mockResolvedValue({});
  renderPage('/import/vault');
  find(words.toUpperCase());
  await screen.findByText('You have its recovery key');
  expect(mocks.findVaults).toHaveBeenCalledWith({ query: words });

  fireEvent.change(screen.getByRole('textbox', { name: 'Name' }), {
    target: { value: 'Savings' },
  });
  fireEvent.click(button('Add Vault'));
  await screen.findByText(/^\/wallet/);
  expect(mocks.importVault).toHaveBeenCalledWith({
    name: 'Savings',
    vault_id: 'vault1abc',
    recovery_kit: null,
    key: words,
    login: true,
    emoji: null,
  });
});

it('lets the user choose between several vaults', async () => {
  mocks.findVaults.mockResolvedValue({
    vaults: [
      found({ vault_id: 'vault1first', key_role: 'recovery' }),
      found({
        vault_id: 'vault1second',
        launcher_id: '0b',
        key_role: 'former_recovery',
      }),
    ],
    is_complete: true,
  });
  mocks.importVault.mockResolvedValue({});
  renderPage('/import/vault');
  find(words);
  await screen.findByText('These words belong to several vaults');
  fireEvent.click(button(/These words no longer recover this vault/));

  // The words aren't a key of this vault, so they aren't kept for it.
  fireEvent.change(screen.getByRole('textbox', { name: 'Name' }), {
    target: { value: 'Old' },
  });
  fireEvent.click(button('Add Without a Key'));
  await waitFor(() =>
    expect(mocks.importVault).toHaveBeenCalledWith(
      expect.objectContaining({ vault_id: 'vault1second', key: null }),
    ),
  );
});

it("doesn't call it missing if the network didn't answer everything", async () => {
  mocks.findVaults.mockResolvedValue({ vaults: [], is_complete: false });
  renderPage('/import/vault');
  find('vault1abc');
  await screen.findByText("Sage couldn't check everything");
  expect(screen.queryByText('No vault was found')).toBeNull();
});

it("says what to try if an ID or address doesn't lead to a vault", async () => {
  mocks.findVaults.mockRejectedValue({ kind: 'not_found', reason: 'None' });
  renderPage('/import/vault');
  find('vault1abc');
  await screen.findByText('No vault was found');
  find('txch1abc');
  await screen.findByText("Can't find it by address");
  expect(mocks.addError).not.toHaveBeenCalled();
});

it("doesn't promise what a key can't do during a recovery", async () => {
  mocks.findVaults.mockResolvedValue({
    vaults: [found({ key_role: 'recovery', state: 'recovering' })],
    is_complete: true,
  });
  renderPage('/import/vault');
  find(words);
  await screen.findByText('You have its recovery key');
  screen.getByText('Sage keeps these words on this device.');
  expect(screen.queryByText(/recover it to a new custody key/)).toBeNull();
});

it('adds a key that was entered for a vault found by its ID', async () => {
  mocks.findVaults.mockResolvedValue({ vaults: [found()], is_complete: true });
  mocks.importVault.mockResolvedValue({});
  renderPage('/import/vault');
  find('vault1abc');
  fireEvent.change(await screen.findByRole('textbox', { name: 'Name' }), {
    target: { value: 'Savings' },
  });
  const key = screen.getByRole('textbox', { name: /^Recovery or Custody/ });
  fireEvent.change(key, { target: { value: 'word word' } });
  expect(isDisabled('Add Vault')).toBe(true);
  fireEvent.change(key, { target: { value: otherWords } });
  fireEvent.click(button('Add Vault'));
  await waitFor(() =>
    expect(mocks.importVault).toHaveBeenCalledWith(
      expect.objectContaining({ key: otherWords }),
    ),
  );
});

it('notices recovery words in the ordinary import', async () => {
  mocks.findVaults.mockResolvedValue({
    vaults: [found({ key_role: 'recovery' })],
    is_complete: true,
  });
  renderPage('/import');
  const [key, name] = screen.getAllByRole('textbox');
  fireEvent.change(key, { target: { value: words } });
  fireEvent.change(name, { target: { value: 'Wallet' } });
  await waitFor(() => expect(isDisabled('Add Wallet')).toBe(false));
  fireEvent.click(button('Add Wallet'));
  await screen.findByText('These words recover a vault');
  expect(mocks.importWallet).not.toHaveBeenCalled();

  fireEvent.click(button('Add the Vault'));
  await screen.findByText('You have its recovery key');
});

async function importWords() {
  renderPage('/import');
  const [key, name] = screen.getAllByRole('textbox');
  fireEvent.change(key, { target: { value: words } });
  fireEvent.change(name, { target: { value: 'Wallet' } });
  await waitFor(() => expect(isDisabled('Add Wallet')).toBe(false));
  fireEvent.click(button('Add Wallet'));
  await waitFor(() => expect(mocks.findVaults).toHaveBeenCalled());
}

it("doesn't add anything after the user leaves the ordinary import", async () => {
  let answer: (value: unknown) => void = () => undefined;
  mocks.findVaults.mockReturnValue(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  await importWords();
  cleanup();
  answer({ vaults: [], is_complete: true });
  await new Promise((resolve) => setTimeout(resolve, 50));
  expect(mocks.importWallet).not.toHaveBeenCalled();
});

it("doesn't wait long for whether words recover a vault", async () => {
  const setTimeout = vi.spyOn(globalThis, 'setTimeout');
  mocks.findVaults.mockReturnValue(new Promise(() => undefined));
  mocks.importWallet.mockResolvedValue({});
  await importWords();
  expect(mocks.findVaults).toHaveBeenCalledWith({
    query: words,
    time_limit: 10,
  });
  const limit = setTimeout.mock.calls.find(([, delay]) => delay === 10_000);
  setTimeout.mockRestore();
  expect(mocks.importWallet).not.toHaveBeenCalled();
  limit?.[0]();
  await screen.findByText(/^\/wallet/);
});

it('adds words that used to recover a vault as a wallet', async () => {
  mocks.findVaults.mockResolvedValue({
    vaults: [found({ key_role: 'former_recovery' })],
    is_complete: true,
  });
  mocks.importWallet.mockResolvedValue({});
  await importWords();
  await screen.findByText(/^\/wallet/);
});

it('adds an ordinary wallet even if it is offline', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  mocks.findVaults.mockRejectedValue({ kind: 'wallet', reason: 'No peers' });
  mocks.importWallet.mockResolvedValue({});
  renderPage('/import');
  const [key, name] = screen.getAllByRole('textbox');
  fireEvent.change(key, { target: { value: words } });
  fireEvent.change(name, { target: { value: 'Wallet' } });
  await waitFor(() => expect(isDisabled('Add Wallet')).toBe(false));
  fireEvent.click(button('Add Wallet'));
  await screen.findByText(/^\/wallet/);
});

const creation = (
  operation: Partial<NonNullable<VaultInfo['operation']>>,
): Partial<VaultInfo> => ({
  vault_id: 'vault1abc',
  state: 'not_synced',
  operation: {
    kind: 'create',
    state: 'pending',
    target: null,
    fee: '1',
    payer: 7,
    confirmations: 0,
    required_confirmations: 32,
    error: null,
    started_at: 1,
    ...operation,
  },
});

it('only shows the address once the vault exists', async () => {
  mocks.sync.receive_address = 'txch1address';
  mocks.vault.current = creation({});
  renderPage('/vault/new');
  await screen.findByText('Creating Your Vault');
  expect(screen.queryByText('txch1address')).toBeNull();
  cleanup();

  mocks.vault.current = creation({ state: 'confirming', confirmations: 3 });
  renderPage('/vault/new');
  await screen.findByText('txch1address');
  await screen.findByText('Wait a little before you move large amounts in');
  cleanup();

  mocks.vault.current = creation({ state: 'failed' });
  renderPage('/vault/new');
  await screen.findByText("This vault wasn't created");
  expect(screen.queryByText('txch1address')).toBeNull();
});
