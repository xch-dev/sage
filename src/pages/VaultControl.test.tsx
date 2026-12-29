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
  offersEnabled: true,
  addError: vi.fn(),
  addVaultKey: vi.fn(),
  cancelOffers: vi.fn(),
  signCoinSpends: vi.fn(),
  cancelVaultOperation: vi.fn(),
  changeVaultKeys: vi.fn(),
  deleteKey: vi.fn(),
  finishVaultRecovery: vi.fn(),
  continueVaultRecovery: vi.fn(),
  getOffers: vi.fn(),
  getOffer: vi.fn(),
  getReservedCoins: vi.fn(),
  getVaultPayers: vi.fn(),
  generateMnemonic: vi.fn(),
  startVaultRecovery: vi.fn(),
  stopVaultRecovery: vi.fn(),
  vault: { current: null as unknown },
}));

// Not a real phrase.
const words = Array.from({ length: 24 }, (_, i) => `word${i + 1}`).join(' ');
const otherWords = words.replace(/word/g, 'other');

vi.mock('@/lib/features', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/lib/features')>()),
  get offersEnabled() {
    return mocks.offersEnabled;
  },
}));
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
  custody: signers('aaaa000000001111', 11),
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
  stopped_recovery: null,
  can_be_found: true,
  ...info,
});

const recovering = (recovery: Partial<VaultRecoveryInfo> = {}): VaultInfo =>
  vault({
    state: 'recovering',
    recovery: {
      started_at: 1,
      finishes_at: Math.floor(Date.now() / 1000) + 3 * 3600,
      target: { ...setup, custody: signers('cccc000000003333', 12) },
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
    setup: { ...setup, custody: signers('aaaa000000001111', null) },
    ...info,
  });

const offer = (
  offer_id: string,
  reserved_coins: boolean,
  status: OfferRecord['status'] = 'active',
) =>
  ({
    offer_id,
    reserved_coins,
    kind: 'full',
    status,
    summary: { partial: null },
  }) as unknown as OfferRecord;

const mockOffers = (offers: OfferRecord[]) =>
  mocks.getOffers.mockImplementation(async ({ status }) => {
    const found = offers.filter((offer) => offer.status === status);
    return { offers: found, total: found.length };
  });

beforeEach(() => {
  mocks.offersEnabled = true;
  mocks.generateMnemonic.mockResolvedValue({ mnemonic: words });
  localStorage.clear();
  mocks.getVaultPayers.mockResolvedValue({ payers: [payer] });
  mockOffers([]);
  mocks.getReservedCoins.mockResolvedValue({ coins: [] });
  mocks.startVaultRecovery.mockResolvedValue({ fee: '100', payer });
  mocks.stopVaultRecovery.mockResolvedValue({ fee: '100', payer: null });
  mocks.finishVaultRecovery.mockResolvedValue({ fee: '100', payer });
  mocks.changeVaultKeys.mockResolvedValue({
    fee: '100',
    payer: null,
    replaces_custody_key: false,
  });
  mocks.cancelOffers.mockResolvedValue({
    summary: { fee: '51' },
    coin_spends: [{ coin: 'reviewed batch' }],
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

async function backUpWords(phrase = words) {
  await waitForButton('Continue');
  fireEvent.click(button('Continue'));
  fireEvent.change(screen.getByRole('textbox', { name: 'Recovery Words' }), {
    target: { value: phrase },
  });
  fireEvent.click(button('Continue'));
}

it('recovers with typed words, which another wallet pays for', async () => {
  renderPage('/keys/recover', viewOnly());
  expect(mocks.startVaultRecovery).not.toHaveBeenCalled();
  expect(isDisabled('Start Recovery')).toBe(true);

  fireEvent.change(screen.getByRole('textbox', { name: /24 Recovery/ }), {
    target: { value: words },
  });
  await waitForButton('Start Recovery');
  fireEvent.click(button('Start Recovery'));
  await screen.findByText('at /wallet');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith({
    recovery_keys: [words],
    custody_keys: [{ kind: 'new' }],
    custody_threshold: 1,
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
  await waitForButton('Start Recovery');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith(
    expect.objectContaining({ recovery_keys: null, auto_submit: false }),
  );
  fireEvent.click(screen.getByRole('radio', { name: /Enter the 24 Words/ }));
  await waitFor(() => expect(isDisabled('Start Recovery')).toBe(true));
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
  await waitForButton('Start Recovery');
  expect(mocks.startVaultRecovery).toHaveBeenLastCalledWith(
    expect.objectContaining({ fee: '0', payer: null }),
  );
});

it("doesn't recover with the custody key, but adds it", async () => {
  mocks.startVaultRecovery.mockRejectedValue({
    kind: 'vault_custody_key',
    reason: 'Custody Key',
  });
  mocks.addVaultKey.mockResolvedValue({ role: 'custody' });
  renderPage('/keys/recover', viewOnly());
  fireEvent.change(screen.getByRole('textbox', { name: /24 Recovery/ }), {
    target: { value: words },
  });
  await screen.findByText("That's your custody key");
  expect(screen.queryByRole('button', { name: 'Start Recovery' })).toBeNull();

  fireEvent.click(button('Use It in Sage'));
  await screen.findByText('at /wallet');
  expect(mocks.addVaultKey).toHaveBeenCalledWith({ key: words });
});

it('warns without offering or signing a cancellation when offers are disabled', async () => {
  mocks.offersEnabled = false;
  mockOffers([offer('reserved', true)]);
  mocks.getReservedCoins.mockResolvedValue({
    coins: [{ coin_id: '01', asset: {}, amount: '5', offer_id: null }],
  });
  renderPage('/keys/change', vault());
  fireEvent.click(button('Continue'));
  await screen.findByText('You have 1 open offer');
  screen.getByText(/after the keys change/);
  expect(screen.queryByText(/Offers page|Cancel It First/)).toBeNull();
  await waitForButton('Change Keys');
  fireEvent.click(button('Change Keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.cancelOffers).not.toHaveBeenCalled();
  expect(mocks.signCoinSpends).not.toHaveBeenCalled();
  cleanup();

  renderPage('/keys/recover', viewOnly());
  await screen.findByText(/during and after the recovery/);
  expect(screen.queryByText(/Offers page/)).toBeNull();
});

it('cancels the offers that could still be taken before it changes the keys', async () => {
  mockOffers([
    offer('normal', false),
    offer('reserved', true),
    offer('second', true),
  ]);
  renderPage('/keys/change', vault());
  fireEvent.click(button('Continue'));
  await screen.findByText('You have 3 open offers');
  await waitForButton('Change Keys');
  expect(mocks.cancelOffers).toHaveBeenCalledWith(
    expect.objectContaining({ offer_ids: ['reserved', 'second'] }),
  );
  expect(mocks.cancelOffers).not.toHaveBeenCalledWith(
    expect.objectContaining({ auto_submit: true }),
  );

  // The offers are gone, but the keys didn't change.
  const failure = { kind: 'wallet', reason: 'No peers' };
  mocks.changeVaultKeys.mockRejectedValueOnce(failure);
  fireEvent.click(button('Change Keys'));
  await screen.findByText('Your offers are being cancelled');
  expect(mocks.addError).toHaveBeenCalledWith(failure);
  expect(mocks.cancelOffers).not.toHaveBeenCalledWith(
    expect.objectContaining({ auto_submit: true }),
  );
  expect(mocks.signCoinSpends).toHaveBeenCalledWith({
    coin_spends: [{ coin: 'reviewed batch' }],
    auto_submit: true,
  });
  const cancellations = mocks.cancelOffers.mock.calls.length;

  await waitForButton('Change Keys');
  fireEvent.click(button('Change Keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.cancelOffers).toHaveBeenCalledTimes(cancellations);
  expect(mocks.signCoinSpends).toHaveBeenCalledOnce();
  expect(mocks.changeVaultKeys).toHaveBeenLastCalledWith({
    custody_keys: [{ kind: 'new' }],
    custody_threshold: 1,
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

it("says which offers it can't cancel before it changes the keys", async () => {
  mockOffers([offer('unconfirmed', true, 'pending')]);
  mocks.getReservedCoins.mockResolvedValue({
    coins: [{ coin_id: '01', asset: {}, amount: '5', offer_id: null }],
  });
  renderPage('/keys/change', vault());
  fireEvent.click(button('Continue'));
  await screen.findByText('You have 1 open offer');
  screen.getByText(/can't be cancelled yet/);
  screen.getByText(/The Offers page lists coins/);
  await waitForButton('Change Keys');
  expect(mocks.cancelOffers).not.toHaveBeenCalled();
});

it("only warns about coins of offers that aren't over", async () => {
  const over = { ...offer('over', true), status: 'expired' };
  mocks.getOffer.mockResolvedValue({ offer: over });
  const reserve = (offer_id: string | null) =>
    mocks.getReservedCoins.mockResolvedValue({
      coins: [{ coin_id: '01', asset: {}, amount: '5', offer_id }],
    });

  reserve('over');
  renderPage('/keys/recover', viewOnly());
  await waitFor(() => expect(mocks.getOffer).toHaveBeenCalled());
  await new Promise((resolve) => setTimeout(resolve, 50));
  expect(screen.queryByText(/Coins are set aside/)).toBeNull();
  cleanup();

  reserve(null);
  renderPage('/keys/recover', viewOnly());
  await screen.findByText(/set aside for offers that this wallet doesn't have/);
});

it('rebuilds the cancellation after a failed submission', async () => {
  mockOffers([offer('reserved', true)]);
  mocks.signCoinSpends.mockRejectedValueOnce({
    kind: 'wallet',
    reason: 'Spent',
  });
  renderPage('/keys/change', vault());
  fireEvent.click(button('Continue'));
  await waitForButton('Change Keys');
  mocks.cancelOffers.mockResolvedValue({
    summary: { fee: '71' },
    coin_spends: [{ coin: 'fresh' }],
  });
  fireEvent.click(button('Change Keys'));
  await waitFor(() => expect(mocks.addError).toHaveBeenCalled());
  expect(isDisabled('Change Keys')).toBe(true);
  await waitForButton('Change Keys');
  fireEvent.click(button('Change Keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.signCoinSpends).toHaveBeenLastCalledWith({
    coin_spends: [{ coin: 'fresh' }],
    auto_submit: true,
  });
});

it.each(['change', 'replace'])(
  'requires a new backup and preview on %s after returning from review',
  async (flow) => {
    const replacing = flow === 'replace';
    const submit = replacing ? 'Stop the Recovery' : 'Change Keys';
    const command = replacing ? mocks.stopVaultRecovery : mocks.changeVaultKeys;
    if (replacing) {
      renderPage('/keys/replace-recovery', recovering({ is_expected: false }));
    } else {
      renderPage('/keys/change', vault());
      fireEvent.click(screen.getByRole('switch', { name: 'Recovery Key' }));
      fireEvent.click(button('Continue'));
    }
    await backUpWords();
    await waitForButton(submit);
    const back = screen.getAllByRole('button', { name: 'Back' }).pop();
    if (!back) throw new Error('Expected a Back button on the review step');
    fireEvent.click(back);
    if (!replacing) fireEvent.click(button('Continue'));
    fireEvent.click(
      screen.getByRole('switch', { name: 'Keep a Copy in Sage' }),
    );
    let finish!: (value: { mnemonic: string }) => void;
    mocks.generateMnemonic.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    fireEvent.click(button('Regenerate'));
    expect(isDisabled('Continue')).toBe(true);
    finish({ mnemonic: otherWords });
    command.mockResolvedValue({
      fee: '123',
      payer: null,
      replaces_custody_key: false,
    });
    await backUpWords(otherWords);
    expect(isDisabled(submit)).toBe(true);
    await waitForButton(submit);
    fireEvent.click(button(submit));
    await waitFor(() =>
      expect(command).toHaveBeenLastCalledWith(
        expect.objectContaining({
          recovery_keys: [otherWords],
          save_recovery_keys: false,
          auto_submit: true,
          fee: '123',
        }),
      ),
    );
  },
);

it('changes only the recovery key and wait', async () => {
  mocks.changeVaultKeys.mockResolvedValue({
    fee: '100',
    payer: null,
    replaces_custody_key: true,
  });
  renderPage('/keys/change', vault());
  fireEvent.click(screen.getByRole('switch', { name: 'Custody Key' }));
  expect(isDisabled('Continue')).toBe(true);
  fireEvent.click(screen.getByRole('switch', { name: 'Recovery Key' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Recovery Wait' }));
  const wait = screen.getByRole('textbox', { name: 'Recovery Wait' });
  fireEvent.change(wait, { target: { value: '0.5' } });
  expect(isDisabled('Continue')).toBe(true);
  fireEvent.change(wait, { target: { value: '24' } });
  fireEvent.click(button('Continue'));

  await backUpWords();
  await screen.findByText(/set up exactly like that before/);
  screen.getByText(/Keep them if another wallet or vault still needs them/);
  fireEvent.click(button('Change Keys'));
  await screen.findByRole('group', { name: 'Keys' });
  expect(mocks.changeVaultKeys).toHaveBeenLastCalledWith(
    expect.objectContaining({
      custody_keys: null,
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
  expect(screen.queryByRole('button', { name: 'Change Keys' })).toBeNull();
});

it('stops a recovery that somebody else started with a new recovery key', async () => {
  renderPage('/notices', recovering({ is_expected: false }));
  screen.getByText('Someone started recovering this vault');
  fireEvent.click(button('Stop and Replace Recovery Key'));

  await backUpWords();
  await waitForButton('Stop the Recovery');
  screen.getByText(/Keep them if another wallet or vault still needs them/);
  fireEvent.click(button('Stop the Recovery'));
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

it('stops a recovery even while something else is being done to the vault', async () => {
  const waiting = {
    kind: 'finish_recovery',
    state: 'waiting',
    target: null,
    fee: '1',
    payer: null,
    confirmations: 0,
    required_confirmations: 32,
    error: null,
    started_at: 1,
  } as const;
  renderPage('/keys/replace-recovery', {
    ...recovering({ is_expected: false }),
    operation: waiting,
  });
  await backUpWords();
  await waitForButton('Stop the Recovery');
  cleanup();

  renderPage('/keys/replace-recovery', {
    ...recovering({ is_expected: false }),
    operation: { ...waiting, kind: 'stop_recovery', state: 'pending' },
  });
  expect(screen.queryByRole('button', { name: 'Continue' })).toBeNull();
});

it("warns about an open recovery that Sage can't stop", () => {
  renderPage('/notices', recovering({ is_sealed: false, can_stop: false }));
  expect(screen.getByRole('alert').textContent).toContain('left it open');
  button('Add Custody Key');
});

it('asks for each of the recovery keys that are needed again', async () => {
  mocks.continueVaultRecovery.mockResolvedValue({});
  const key = (key: string) => signers(key, null).keys[0];
  renderPage(
    '/notices',
    viewOnly({
      setup: {
        ...setup,
        recovery: {
          keys: [key('01'), key('02'), key('03')],
          threshold: 2,
          can_sign: false,
        },
      },
      operation: {
        kind: 'start_recovery',
        state: 'needs_key',
        target: null,
        fee: '1',
        payer: 7,
        confirmations: 0,
        required_confirmations: 32,
        error: null,
        started_at: 1,
      },
    }),
  );
  const fields = screen.getAllByRole('textbox');
  expect(fields).toHaveLength(2);
  fireEvent.change(fields[0], { target: { value: words } });
  expect(isDisabled('Continue')).toBe(true);
  fireEvent.change(fields[1], { target: { value: otherWords } });
  fireEvent.click(button('Continue'));
  await waitFor(() =>
    expect(mocks.continueVaultRecovery).toHaveBeenCalledWith({
      recovery_keys: [words, otherWords],
    }),
  );
});

it('asks for the custody key if only that can stop a recovery', () => {
  renderPage('/notices', recovering({ is_expected: false, can_stop: false }));
  button('Add Custody Key');
  expect(screen.queryByRole('button', { name: /Stop/ })).toBeNull();
});

it('finishes a recovery once the wait is over', async () => {
  renderPage('/notices', recovering());
  screen.getByText('Recovery in Progress');
  expect(screen.queryByRole('button', { name: 'Finish Recovery' })).toBeNull();
  cleanup();

  renderPage('/notices', recovering({ is_wait_over: true }));
  screen.getByText('Your recovery is ready to finish');
  fireEvent.click(button('Finish Recovery'));
  await waitForButton('Finish Recovery');
  fireEvent.click(button('Finish Recovery'));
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
  button('Stop and Replace Recovery Key');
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
  fireEvent.click(button('Finish Recovery'));
  await waitFor(() => expect(mocks.finishVaultRecovery).toHaveBeenCalled());
  expect(isDisabled('Finish Recovery')).toBe(true);
  fireEvent.click(screen.getByRole('checkbox'));
  await waitForButton('Finish Recovery');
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
        started_at: 1,
      },
    }),
  );
  screen.getByText('Waiting for an Earlier Transaction');
  fireEvent.click(button('Cancel'));
  fireEvent.click(await screen.findByRole('button', { name: /^Cancel It/ }));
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

it('says that a recovery was stopped from somewhere else until it is dismissed', () => {
  const stopped = () => screen.queryByText('Your recovery was stopped');
  const show = (info: VaultInfo) => {
    cleanup();
    renderPage('/notices', info);
  };

  show(vault());
  expect(stopped()).toBeNull();

  // It isn't known yet what the vault is now.
  show(vault({ stopped_recovery: 'aa', state: 'not_synced', setup: null }));
  expect(stopped()).toBeNull();

  show(vault({ stopped_recovery: 'aa' }));
  expect(stopped()).not.toBeNull();

  // Whoever started another one is more important.
  show({ ...recovering({ is_expected: false }), stopped_recovery: 'aa' });
  screen.getByText(/^Someone started recovering/);
  expect(stopped()).toBeNull();

  show(vault({ stopped_recovery: 'aa' }));
  fireEvent.click(button('Dismiss'));
  expect(stopped()).toBeNull();
  show(vault({ stopped_recovery: 'aa' }));
  expect(stopped()).toBeNull();

  // That's only for this vault, and the next one can be stopped as well.
  show(vault({ vault_id: 'vault1xyz', stopped_recovery: 'bb' }));
  fireEvent.click(button('Dismiss'));
  show(vault({ stopped_recovery: 'aa' }));
  expect(stopped()).toBeNull();
  show(vault({ stopped_recovery: 'cc' }));
  expect(stopped()).not.toBeNull();
});

it('keeps what failed in several vaults dismissed', () => {
  const failed = (id: string) =>
    vault({
      vault_id: id,
      operation: {
        kind: 'change_keys',
        state: 'failed',
        target: null,
        fee: '1',
        payer: null,
        confirmations: 0,
        required_confirmations: 32,
        error: null,
        started_at: 1,
      },
    });

  for (const id of ['vault1abc', 'vault1xyz']) {
    cleanup();
    renderPage('/notices', failed(id));
    screen.getByText("The keys weren't changed");
    fireEvent.click(button('Dismiss'));
  }

  cleanup();
  renderPage('/notices', failed('vault1abc'));
  expect(screen.queryByText("The keys weren't changed")).toBeNull();
});

it('asks nobody to stop a recovery that is already being stopped', () => {
  renderPage('/offers', {
    ...recovering({ is_expected: false }),
    operation: {
      kind: 'stop_recovery',
      state: 'pending',
      target: null,
      fee: '1',
      payer: 7,
      confirmations: 0,
      required_confirmations: 32,
      error: null,
      started_at: 1,
    },
  });
  screen.getByText(/The recovery is being stopped/);
  expect(screen.queryByText(/Someone started recovering/)).toBeNull();
});

it('asks for the custody key if there are enough that it can use', () => {
  const [key] = viewOnly().setup?.custody.keys ?? [];
  const passkey = { ...key, key: 'dddd', kind: 'passkey' as const };
  const show = (threshold: number) =>
    renderPage(
      '/notices',
      viewOnly({
        setup: {
          ...setup,
          custody: { keys: [passkey, key], threshold, can_sign: false },
        },
      }),
    );

  show(1);
  screen.getByText(/Sage doesn't have its custody key/);
  cleanup();
  show(2);
  screen.getByText(/controlled by a key that Sage can't use yet/);
});

it("says on other pages why the vault can't send", () => {
  renderPage('/offers', vault());
  expect(document.body.textContent).toBe('');
  cleanup();

  renderPage('/offers', viewOnly());
  screen.getByText(/Add its custody key/);
  cleanup();

  // Adding a key wouldn't help with these.
  renderPage('/offers', vault({ setup: null }));
  screen.getByText(/doesn't know how it's set up/);
  cleanup();
  const passkey = { ...setup.custody.keys[0], kind: 'passkey' as const };
  const custody = { ...setup.custody, keys: [passkey], can_sign: false };
  renderPage('/offers', vault({ setup: { ...setup, custody } }));
  screen.getByText(/can't use its kind of custody key/);
  cleanup();

  renderPage('/offers', recovering({ is_expected: false }));
  screen.getByText(/^Someone started recovering/);
});
