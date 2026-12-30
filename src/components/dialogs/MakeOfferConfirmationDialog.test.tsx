// @vitest-environment jsdom

import type { GetFeeRateResponse } from '@/bindings';
import { OfferRevocationWarning } from '@/components/RevocableWarning';
import { toAddress } from '@/lib/utils';
import type { OfferState } from '@/state';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

const rates = vi.hoisted(() => ({
  current: null as GetFeeRateResponse | null,
}));

const getToken = vi.hoisted(() => vi.fn().mockResolvedValue({ token: null }));
vi.mock('@/bindings', () => ({
  commands: {
    getToken,
  },
}));
const wallet = vi.hoisted(() => ({ isVault: false }));
vi.mock('@/contexts/WalletContext', () => ({ useWallet: () => wallet }));
vi.mock('theme-o-rama', () => ({
  useTheme: () => ({ currentTheme: null }),
}));
vi.mock('@/lib/marketplaces', () => ({
  marketplaces: [{ id: 'market', name: 'Market', isSupported: () => true }],
}));
vi.mock('@/hooks/useFeeRates', () => ({
  useFeeRates: () => rates.current,
}));

import { MakeOfferConfirmationDialog } from './MakeOfferConfirmationDialog';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(() => {
  cleanup();
  rates.current = null;
  wallet.isVault = false;
});

const offerState: OfferState = {
  offered: { tokens: [], nfts: [], options: [] },
  requested: { tokens: [], nfts: [], options: [] },
  fee: '0',
  expiration: null,
  splitNftOffers: false,
  preSplit: true,
  preSplitFee: '',
};

function renderDialog(
  preSplitFee: string | null,
  state = offerState,
  upload = false,
) {
  const onConfirm = vi.fn();
  render(
    <I18nProvider i18n={i18n}>
      <MakeOfferConfirmationDialog
        open
        onOpenChange={vi.fn()}
        onConfirm={onConfirm}
        offerState={state}
        splitNftOffers={false}
        fee='0'
        preSplitFee={preSplitFee}
        enabledMarketplaces={upload ? { market: true } : undefined}
      />
    </I18nProvider>,
  );
  return onConfirm;
}

/** The split fee as it's shown, after its label. */
function splitFee() {
  const line = screen.getByText(/Split Fee:/, { selector: 'p' });
  return line.textContent?.replace('Split Fee:', '').trim();
}

function confirm() {
  fireEvent.click(screen.getByRole('button', { name: 'Confirm & Create' }));
}

describe('MakeOfferConfirmationDialog split fee', () => {
  it("shows a tier's estimated rate and confirms the split at it", () => {
    rates.current = {
      fee_per_cost: 5,
      minimum_fee_per_cost: 5,
      tiers: [
        { name: 'fast', target_time: 60, fee_per_cost: 48.15 },
        { name: 'standard', target_time: 300, fee_per_cost: 12.5 },
        { name: 'economy', target_time: 3600, fee_per_cost: 5 },
      ],
    };
    const onConfirm = renderDialog('auto:fast');

    expect(splitFee()).toBe('Automatic, 48.15 mojos per cost');

    // Fixed at the rate shown, so a newer estimate doesn't change what's paid.
    confirm();
    expect(onConfirm).toHaveBeenCalledWith('auto:48.15', offerState);
  });

  it('shows the recommended rate without estimates', () => {
    rates.current = { fee_per_cost: 5, minimum_fee_per_cost: 5, tiers: [] };
    const onConfirm = renderDialog('auto:fast');

    expect(splitFee()).toBe('Automatic, 5 mojos per cost');
    confirm();
    expect(onConfirm).toHaveBeenCalledWith('auto:5', offerState);
  });

  it('leaves a tier to be priced later until the rates load', () => {
    const onConfirm = renderDialog('auto:standard');

    expect(splitFee()).toBe('Automatic');
    confirm();
    expect(onConfirm).toHaveBeenCalledWith('auto:standard', offerState);
  });

  it('shows and confirms an entered rate as it was entered', () => {
    rates.current = { fee_per_cost: 5, minimum_fee_per_cost: 5, tiers: [] };
    const onConfirm = renderDialog('auto:5.123');

    expect(splitFee()).toBe('Automatic, 5.123 mojos per cost');
    confirm();
    expect(onConfirm).toHaveBeenCalledWith('auto:5.123', offerState);
  });

  it('confirms a split fee amount as it is', () => {
    const onConfirm = renderDialog('0.0001');

    confirm();
    expect(onConfirm).toHaveBeenCalledWith('0.0001', offerState);
  });
});

it('only confirms the revocation terms shown for the requested token', async () => {
  const asset_id = 'ab'.repeat(32);
  const hash = '07'.repeat(32);
  let resolve!: (response: { token: unknown }) => void;
  const lookup = new Promise<{ token: unknown }>((done) => {
    resolve = done;
  });
  getToken.mockImplementation(({ asset_id: id }) =>
    id ? lookup : Promise.resolve({ token: null }),
  );
  const onConfirm = renderDialog(null, {
    ...offerState,
    requested: { ...offerState.requested, tokens: [{ asset_id, amount: '1' }] },
  });
  confirm();
  expect(onConfirm).not.toHaveBeenCalled();
  resolve({
    token: {
      asset_id,
      name: 'Sample',
      ticker: 'TKN',
      precision: 3,
      revocation_address: toAddress(hash, 'txch'),
    },
  });
  await waitFor(() =>
    expect(
      screen
        .getByRole('button', { name: 'Confirm & Create' })
        .hasAttribute('disabled'),
    ).toBe(false),
  );
  expect(screen.getByText(toAddress(hash, 'txch'))).toBeTruthy();
  confirm();
  expect(
    onConfirm.mock.calls[0][1].requested.tokens[0].hidden_puzzle_hash,
  ).toBe(hash);
  getToken.mockResolvedValue({ token: null });
});

describe('MakeOfferConfirmationDialog for a vault', () => {
  it('waits for the reservation before making the offer public', () => {
    wallet.isVault = true;
    renderDialog('0.001', offerState, true);
    expect(screen.getByText(/public on Market after/)).toBeTruthy();
    expect(screen.queryByText(/immediately public/)).toBeNull();

    cleanup();
    renderDialog(null, offerState, true);
    expect(screen.getByText(/immediately public/)).toBeTruthy();
    expect(screen.queryByText(/public on Market after/)).toBeNull();
  });

  it('warns about an offer that never expires, unless its coins are set aside', () => {
    wallet.isVault = true;
    renderDialog(null);
    expect(screen.getByText('Never expires')).toBeTruthy();
    expect(screen.getByText(/can hold up a recovery/)).toBeTruthy();

    cleanup();
    renderDialog('0.001');
    expect(screen.queryByText(/can hold up a recovery/)).toBeNull();
    expect(screen.getByText('Reserved Coins')).toBeTruthy();
    expect(screen.queryByText('Pre-split Coins')).toBeNull();
  });

  it("doesn't mention recoveries or the expiration to other wallets", () => {
    renderDialog(null);
    expect(screen.queryByText('Expiration')).toBeNull();
    expect(screen.queryByText(/can hold up a recovery/)).toBeNull();
  });
});

it('shows the revoker specified by a site even without a wallet lookup', () => {
  const hash = '04'.repeat(32);
  render(
    <I18nProvider i18n={i18n}>
      <OfferRevocationWarning
        hiddenPuzzleHash={hash}
        prefix='txch'
        address={null}
      />
    </I18nProvider>,
  );
  expect(screen.getByText(toAddress(hash, 'txch'))).toBeTruthy();
});
