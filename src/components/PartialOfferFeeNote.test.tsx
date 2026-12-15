// @vitest-environment jsdom

import { PartialOfferSummary } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

vi.mock('@/state', () => ({
  useWalletState: () => ({
    sync: { unit: { ticker: 'XCH', precision: 12 } },
  }),
}));

const { PartialOfferFeeNote } = await import('./PartialOfferFeeNote');

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

function partial(requiredFee: number | null): PartialOfferSummary {
  return {
    coin_id: 'c'.repeat(64),
    is_verified: true,
    total_offered_amount: 3000,
    remaining_offered_amount: 3000,
    filled_offered_amount: 0,
    filled_requested_amount: 0,
    remaining_requested_amount: 7000,
    min_requested_amount: 1,
    required_fee: requiredFee,
    price_numerator: 3,
    price_denominator: 7,
    fills: [],
  };
}

function text(requiredFee: number | null, feeMojos: string | number | null) {
  const { container } = render(
    <I18nProvider i18n={i18n}>
      <PartialOfferFeeNote partial={partial(requiredFee)} feeMojos={feeMojos} />
    </I18nProvider>,
  );

  return container.textContent ?? '';
}

describe('PartialOfferFeeNote', () => {
  it('adds the required fee to a network fee of zero', () => {
    const note = text(2_000_000_000, 0);

    expect(note).toContain('requires a fee of 0.002 XCH');
    expect(note).toContain('you pay 0.002 XCH in fees');
  });

  it('adds the required fee to the network fee that was entered', () => {
    expect(text(2_000_000_000, '1000000000')).toContain(
      'you pay 0.003 XCH in fees',
    );
  });

  it('gives no total while the network fee is calculated later', () => {
    const note = text(2_000_000_000, null);

    expect(note).toContain('requires a fee of 0.002 XCH');
    expect(note).not.toContain('In total');
  });

  it('says nothing when the offer requires no fee', () => {
    expect(text(0, 5)).toBe('');
    expect(text(null, 5)).toBe('');
  });
});
