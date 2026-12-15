// @vitest-environment jsdom

import { TransactionInput } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import {
  ReclaimedOffersAlert,
  ReclaimedOffersAlertProps,
  reclaimedOfferIds,
} from './ReclaimedOffersAlert';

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

function renderAlert(props: ReclaimedOffersAlertProps) {
  return render(
    <I18nProvider i18n={i18n}>
      <ReclaimedOffersAlert {...props} />
    </I18nProvider>,
  );
}

describe('reclaimedOfferIds', () => {
  it('lists each reclaimed offer once', () => {
    expect(
      reclaimedOfferIds([
        input('a', 'aa'),
        input('b'),
        input('c', '0xAA'),
        input('d', 'bb'),
      ]),
    ).toEqual(['aa', 'bb']);
  });

  it('leaves out the offers being cancelled', () => {
    expect(
      reclaimedOfferIds([input('a', 'aa'), input('b', 'bb')], ['0xaa']),
    ).toEqual(['bb']);
  });
});

describe('ReclaimedOffersAlert', () => {
  it('says that one expired offer is ended', () => {
    renderAlert({ inputs: [input('a', 'aa'), input('b')] });

    expect(screen.getByText('Reclaims Offer Funds')).toBeTruthy();
    expect(
      screen.getByText(
        'This also reclaims the funds of 1 expired partial offer, which ends that offer.',
      ),
    ).toBeTruthy();
  });

  it('counts several offers', () => {
    renderAlert({ inputs: [input('a', 'aa'), input('b', 'bb')] });

    expect(
      screen.getByText(
        'This also reclaims the funds of 2 expired partial offers, which ends those offers.',
      ),
    ).toBeTruthy();
  });

  it('shows nothing when no offer is reclaimed', () => {
    const { container } = renderAlert({ inputs: [input('a'), input('b')] });

    expect(container.textContent).toBe('');
  });

  it('shows nothing when the only offer is the one being cancelled', () => {
    const { container } = renderAlert({
      inputs: [input('a', 'aa')],
      cancelledOfferIds: ['aa'],
    });

    expect(container.textContent).toBe('');
  });
});
