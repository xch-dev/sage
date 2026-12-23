// @vitest-environment jsdom

import { OfferRecord, VaultInfo, VaultRecoveryInfo } from '@/bindings';
import { VaultBanner } from '@/components/vaults/VaultBanner';
import { VaultNotices } from '@/components/vaults/VaultNotices';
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
import { ChangeVaultKeys } from './ChangeVaultKeys';
import { RecoverVault } from './RecoverVault';
import { ReplaceRecoveryKey } from './ReplaceRecoveryKey';
import { VaultKeys } from './VaultKeys';

const mocks = vi.hoisted(() => ({
  addError: vi.fn(),
  addVaultKey: vi.fn(),
  cancelOffers: vi.fn(),
  cancelVaultOperation: vi.fn(),
  changeVaultKeys: vi.fn(),
  deleteKey: vi.fn(),
  finishVaultRecovery: vi.fn(),
  getOffers: vi.fn(),
  getVaultPayers: vi.fn(),
  startVaultRecovery: vi.fn(),
  stopVaultRecovery: vi.fn(),
  vault: { current: null as unknown },
}));

// Not a real phrase.
const words = Array.from({ length: 24 }, (_, i) => `word${i + 1}`).join(' ');

vi.mock('theme-o-rama', () => ({ useTheme: () => ({}) }));
vi.mock('@/bindings', () => ({
  commands: {
    ...mocks,
    generateMnemonic: async () => ({ mnemonic: words }),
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
vi.mock('@/state', () => ({
  useWalletState: (select?: (state: unknown) => unknown) => {
    const state = { sync: { unit: { ticker: 'TXCH', precision: 12 } } };
    return select ? select(state) : state;
  },
}));
vi.mock('@/components/Header', () => ({ default: () => null }));

i18n.loadAndActivate({ locale: 'en', messages: {} });

const payer = {
  fingerprint: 7,
  name: 'Spending',
  emoji: null,
  balance: '1000000000000',
};

const signers = (key: string, fingerprint: number | null) => ({
  keys: [{ kind: 'bls' as const, key, is_puzzle_signed: true, fingerprint }],
  threshold: 1,
  can_sign: fingerprint !== null,
});

const setup = {
  everyday: signers('aaaa000000001111', 11),
  recovery: signers('bbbb000000002222', null),
  recovery_wait: 43200,
};

const vault = (info: Partial<VaultInfo> = {}): VaultInfo => ({
  vault_id: 'vault1abc',
  launcher_id: '0a',
  state: 'active',
  setup,
  recovery: null,
  offer_mode: null,
  operation: null,
  former_keys: [],
  can_be_found: true,
  ...info,
});

const recovering = (recovery: Partial<VaultRecoveryInfo> = {}): VaultInfo =>
  vault({
    state: 'recovering',
    recovery: {
      started_at: 1,
      finishes_at: Math.floor(Date.now() / 1000) + 3 * 3600,
      target: { ...setup, everyday: signers('cccc000000003333', 12) },
      is_sealed: true,
      is_expected: true,
      is_wait_over: false,
      can_stop: true,
      finish: 'available',
      ...recovery,
    },
  });

const viewOnly = (info: Partial<VaultInfo> = {}) =>
  vault({
    setup: { ...setup, everyday: signers('aaaa000000001111', null) },
    ...info,
  });

const offer = (offer_id: string, reserved_coins: boolean) =>
  ({
    offer_id,
    reserved_coins,
    kind: 'full',
    status: 'active',
    summary: { partial: null },
  }) as unknown as OfferRecord;

beforeEach(() => {
  mocks.getVaultPayers.mockResolvedValue({ payers: [payer] });
  mocks.getOffers.mockResolvedValue({ offers: [], total: 0 });
  mocks.startVaultRecovery.mockResolvedValue({ fee: '100', payer });
  mocks.stopVaultRecovery.mockResolvedValue({ fee: '100', payer: null });
  mocks.finishVaultRecovery.mockResolvedValue({ fee: '100', payer });
  mocks.changeVaultKeys.mockResolvedValue({
    fee: '100',
    payer: null,
    replaces_everyday_key: false,
  });
  mocks.cancelOffers.mockResolvedValue({
    summary: { fee: '50' },
    coin_spends: [],
  });
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

function Location() {
  return <div>{`at ${useLocation().pathname}`}</div>;
}

function renderPage(path: string, info: VaultInfo) {
  mocks.vault.current = info;
  render(
    <I18nProvider i18n={i18n}>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path='/keys' element={<VaultKeys />} />
          <Route path='/keys/change' element={<ChangeVaultKeys />} />
          <Route path='/keys/recover' element={<RecoverVault />} />
          <Route
            path='/keys/replace-recovery'
            element={<ReplaceRecoveryKey />}
          />
          <Route path='/notices' element={<VaultNotices />} />
          <Route path='/offers' element={<VaultBanner />} />
          <Route path='*' element={<Location />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>,
  );
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const isDisabled = (name: string | RegExp) =>
  button(name).hasAttribute('disabled');
const waitForButton = (name: string) =>
  waitFor(() => expect(isDisabled(name)).toBe(false));

async function writeDownWords() {
  await waitForButton('I wrote them down');
  fireEvent.click(button('I wrote them down'));
  screen.getAllByRole('textbox').forEach((input) => {
    const label = document.querySelector(`label[for="${input.id}"]`);
    const number = label?.textContent?.replace(/\D/g, '');
    fireEvent.change(input, { target: { value: `word${number}` } });
  });
  fireEvent.click(button('Continue'));
}

it('recovers with typed words, which another wallet pays for', async () => {
  renderPage('/keys/recover', viewOnly());
  expect(mocks.startVaultRecovery).not.toHaveBeenCalled();
  expect(isDisabled('Start recovery')).toBe(true);

  fireEvent.change(screen.getByRole('textbox', { name: /24 recovery/ }), {
    target: { value: words },
  });
  await waitForButton('Start recovery');
  fireEvent.click(button('Start recovery'));
  await screen.findByText('at /wallet');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith({
    recovery_keys: [words],
    everyday_keys: [{ kind: 'new' }],
    everyday_threshold: 1,
    payer: 7,
    fee: '100',
    fee_per_cost: null,
    auto_submit: true,
  });
});

it('recovers with the copy in Sage unless words are typed', async () => {
  renderPage(
    '/keys/recover',
    viewOnly({ setup: { ...setup, recovery: signers('bbbb', 13) } }),
  );
  await waitForButton('Start recovery');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith(
    expect.objectContaining({ recovery_keys: null, auto_submit: false }),
  );
  fireEvent.click(screen.getByRole('radio', { name: /Type the 24 words/ }));
  await waitFor(() => expect(isDisabled('Start recovery')).toBe(true));
});

it('only recovers without a fee if no wallet can pay', async () => {
  mocks.getVaultPayers.mockResolvedValue({
    payers: [{ ...payer, balance: '0' }],
  });
  mocks.startVaultRecovery.mockResolvedValue({ fee: '0', payer: null });
  renderPage(
    '/keys/recover',
    viewOnly({ setup: { ...setup, recovery: signers('bbbb', 13) } }),
  );
  await screen.findByText(/it may take longer/);
  await waitForButton('Start recovery');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith(
    expect.objectContaining({ fee: '0', payer: null }),
  );
});

it("doesn't recover with the everyday key, but adds it", async () => {
  mocks.startVaultRecovery.mockRejectedValue({
    kind: 'vault_everyday_key',
    reason: 'Everyday key',
  });
  mocks.addVaultKey.mockResolvedValue({ role: 'everyday' });
  renderPage('/keys/recover', viewOnly());
  fireEvent.change(screen.getByRole('textbox', { name: /24 recovery/ }), {
    target: { value: words },
  });
  await screen.findByText("That's your everyday key");
  expect(screen.queryByRole('button', { name: 'Start recovery' })).toBeNull();

  fireEvent.click(button('Use it in Sage'));
  await screen.findByText('at /wallet');
  expect(mocks.addVaultKey).toHaveBeenCalledWith({ key: words });
});

it('cancels the offers that could still be taken before it changes the keys', async () => {
  mocks.getOffers.mockResolvedValue({
    offers: [offer('normal', false), offer('reserved', true)],
    total: 2,
  });
  renderPage('/keys/change', vault());
  fireEvent.click(button('Continue'));
  await screen.findByText('You have 2 open offers');
  await waitForButton('Change keys');
  expect(mocks.cancelOffers).toHaveBeenCalledWith(
    expect.objectContaining({ offer_ids: ['reserved'] }),
  );
  expect(mocks.cancelOffers).not.toHaveBeenCalledWith(
    expect.objectContaining({ auto_submit: true }),
  );

  // The offers are gone, but the keys didn't change.
  const failure = { kind: 'wallet', reason: 'No peers' };
  mocks.changeVaultKeys.mockRejectedValueOnce(failure);
  fireEvent.click(button('Change keys'));
  await screen.findByText('Your offers are being cancelled');
  expect(mocks.addError).toHaveBeenCalledWith(failure);
  expect(mocks.cancelOffers).toHaveBeenLastCalledWith({
    offer_ids: ['reserved'],
    fee: '50',
    fee_per_cost: null,
    auto_submit: true,
  });
  const cancellations = mocks.cancelOffers.mock.calls.length;

  await waitForButton('Change keys');
  fireEvent.click(button('Change keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.cancelOffers).toHaveBeenCalledTimes(cancellations);
  expect(mocks.changeVaultKeys).toHaveBeenLastCalledWith({
    everyday_keys: [{ kind: 'new' }],
    everyday_threshold: 1,
    recovery_keys: null,
    recovery_threshold: null,
    save_recovery_keys: false,
    recovery_wait: null,
    payer: null,
    fee: '100',
    fee_per_cost: null,
    auto_submit: true,
  });
});

it('changes only the recovery key and wait', async () => {
  mocks.changeVaultKeys.mockResolvedValue({
    fee: '100',
    payer: null,
    replaces_everyday_key: true,
  });
  renderPage('/keys/change', vault());
  fireEvent.click(screen.getByRole('switch', { name: 'Everyday key' }));
  expect(isDisabled('Continue')).toBe(true);
  fireEvent.click(screen.getByRole('switch', { name: 'Recovery key' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Recovery wait' }));
  const wait = screen.getByRole('textbox', { name: 'Recovery wait' });
  fireEvent.change(wait, { target: { value: '0.5' } });
  expect(isDisabled('Continue')).toBe(true);
  fireEvent.change(wait, { target: { value: '24' } });
  fireEvent.click(button('Continue'));

  await writeDownWords();
  await screen.findByText(/set up exactly like that before/);
  fireEvent.click(button('Change keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.changeVaultKeys).toHaveBeenLastCalledWith(
    expect.objectContaining({
      everyday_keys: null,
      recovery_keys: [words],
      save_recovery_keys: true,
      recovery_wait: 24 * 3600,
      auto_submit: true,
    }),
  );
});

it("doesn't change keys that Sage can't sign with", async () => {
  renderPage('/keys/change', viewOnly());
  await screen.findByRole('group', { name: 'Keys' });
  expect(screen.queryByRole('button', { name: 'Change keys' })).toBeNull();
});

it('stops a recovery that somebody else started with a new recovery key', async () => {
  renderPage('/notices', recovering({ is_expected: false }));
  screen.getByText('Someone started recovering this vault');
  fireEvent.click(button('Stop and replace the recovery key'));

  await writeDownWords();
  await waitForButton('Stop the recovery');
  fireEvent.click(button('Stop the recovery'));
  await screen.findByText('at /wallet');
  expect(mocks.stopVaultRecovery).toHaveBeenLastCalledWith({
    recovery_keys: [words],
    recovery_threshold: 1,
    save_recovery_keys: true,
    payer: null,
    fee: '100',
    fee_per_cost: null,
    auto_submit: true,
  });
});

it('asks for the everyday key if only that can stop a recovery', () => {
  renderPage('/notices', recovering({ is_expected: false, can_stop: false }));
  button('Add the everyday key');
  expect(screen.queryByRole('button', { name: /Stop/ })).toBeNull();
});

it('finishes a recovery once the wait is over', async () => {
  renderPage('/notices', recovering());
  screen.getByText('Recovery in progress');
  expect(screen.queryByRole('button', { name: 'Finish recovery' })).toBeNull();
  cleanup();

  renderPage('/notices', recovering({ is_wait_over: true }));
  screen.getByText('Your recovery is ready to finish');
  fireEvent.click(button('Finish recovery'));
  await waitForButton('Finish recovery');
  fireEvent.click(button('Finish recovery'));
  await waitFor(() =>
    expect(mocks.finishVaultRecovery).toHaveBeenLastCalledWith({
      when_ready: false,
      accept_unknown_keys: false,
      payer: 7,
      fee: '100',
      fee_per_cost: null,
      auto_submit: true,
    }),
  );
});

it("doesn't offer to finish a recovery that should be stopped", () => {
  renderPage(
    '/notices',
    recovering({
      is_wait_over: true,
      is_sealed: false,
      finish: 'stop_instead',
    }),
  );
  screen.getByText(/Stop this recovery now/);
  expect(screen.queryByRole('button', { name: /Finish/ })).toBeNull();
  button('Stop and replace the recovery key');
});

it('makes sure that the user started a recovery that others share', async () => {
  renderPage(
    '/notices',
    recovering({
      is_wait_over: true,
      can_stop: false,
      finish: 'shared_control',
    }),
  );
  fireEvent.click(button('Finish recovery'));
  await waitFor(() => expect(mocks.finishVaultRecovery).toHaveBeenCalled());
  expect(isDisabled('Finish recovery')).toBe(true);
  fireEvent.click(screen.getByRole('checkbox'));
  await waitForButton('Finish recovery');
});

it("shows what's in the way of a key change", async () => {
  mocks.cancelVaultOperation.mockResolvedValue({ fee: '0' });
  renderPage(
    '/notices',
    vault({
      operation: {
        kind: 'change_keys',
        state: 'waiting',
        target: null,
        fee: '1',
        payer: null,
        confirmations: 0,
        required_confirmations: 32,
        error: null,
      },
    }),
  );
  screen.getByText('Waiting for an earlier transaction');
  fireEvent.click(button('Cancel'));
  fireEvent.click(await screen.findByRole('button', { name: /^Cancel it/ }));
  await waitFor(() =>
    expect(mocks.cancelVaultOperation).toHaveBeenCalledWith({
      fee: '0',
      auto_submit: true,
    }),
  );
});

it('offers to delete old keys, but nothing that the vault needs', async () => {
  mocks.deleteKey.mockResolvedValue({});
  renderPage('/keys', vault({ former_keys: [99], can_be_found: false }));
  screen.getByText(/can't find this vault yet/);
  expect(screen.getAllByRole('button', { name: /^Delete/ })).toHaveLength(1);
  fireEvent.click(button('Delete old key 99'));
  fireEvent.click(await screen.findByRole('button', { name: 'Delete' }));
  await waitFor(() =>
    expect(mocks.deleteKey).toHaveBeenCalledWith({
      fingerprint: 99,
      delete_vault_key: true,
    }),
  );
});

it("says on other pages why the vault can't send", () => {
  renderPage('/offers', vault());
  expect(document.body.textContent).toBe('');
  cleanup();

  renderPage('/offers', viewOnly());
  screen.getByText(/^View-only vault/);
  cleanup();

  renderPage('/offers', recovering({ is_expected: false }));
  screen.getByText(/^Someone started recovering/);
});
