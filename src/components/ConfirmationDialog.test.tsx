// @vitest-environment jsdom

import type { TransactionInput, TransactionResponse } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

vi.mock('@/bindings', () => ({
  commands: {},
  events: { syncEvent: { listen: vi.fn() } },
}));
vi.mock('@tauri-apps/plugin-clipboard-manager', () => ({ writeText: vi.fn() }));
vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@/hooks/useBiometric', () => ({
  useBiometric: () => ({ promptIfEnabled: vi.fn() }),
}));
vi.mock('@/hooks/useFeeRates', () => ({ useFeeRates: () => null }));
vi.mock('theme-o-rama', () => ({
  useTheme: () => ({ currentTheme: null }),
}));
vi.mock('@/contexts/WalletContext', () => ({
  useWallet: () => ({ isReadOnly: false, allowUnsigned: false }),
}));

import ConfirmationDialog from './ConfirmationDialog';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

function input(
  coinId: string,
  reclaimedOfferId: string | null = null,
): TransactionInput {
  return {
    coin_id: coinId,
    amount: 1000,
    address: 'xch1test',
    asset: null,
    outputs: [],
    reclaimed_offer_id: reclaimedOfferId,
  };
}

function renderDialog(
  inputs: TransactionInput[],
  cancelledOfferIds?: string[],
) {
  const response: TransactionResponse = {
    summary: {
      fee: 0,
      declared_fee: 0,
      cost: null,
      inputs,
      handles: [],
    },
    coin_spends: [],
  };

  render(
    <I18nProvider i18n={i18n}>
      <ConfirmationDialog
        response={response}
        close={vi.fn()}
        cancelledOfferIds={cancelledOfferIds}
      />
    </I18nProvider>,
  );
}

describe('ConfirmationDialog', () => {
  it('says when the transaction reclaims an expired offer', () => {
    renderDialog([input('a', 'aa'), input('b')]);

    expect(screen.getByText('Reclaims Offer Funds')).toBeTruthy();
  });

  it('says nothing about offers when no input reclaims one', () => {
    renderDialog([input('a'), input('b')]);

    expect(screen.queryByText('Reclaims Offer Funds')).toBeNull();
  });

  it('says nothing about an offer the transaction is meant to cancel', () => {
    renderDialog([input('a', 'aa')], ['aa']);

    expect(screen.queryByText('Reclaims Offer Funds')).toBeNull();
  });
});
