// @vitest-environment jsdom

import { Asset, OfferAsset } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { Assets } from './Assets';

vi.mock('./AddressLabels', () => ({ AddressLabels: () => null }));
vi.mock('@/hooks/useErrors', () => ({ useErrors: () => ({}) }));

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

const WARNING =
  'Whoever controls this address can take the token back at any time.';

function asset(kind: Asset['kind'], revocationAddress: string | null): Asset {
  return {
    asset_id: 'a'.repeat(64),
    name: null,
    ticker: 'SBX',
    precision: 3,
    icon_url: null,
    description: null,
    is_sensitive_content: false,
    is_visible: true,
    revocation_address: revocationAddress,
    kind,
  };
}

function offerAsset(
  asset: Asset,
  underlying?: Asset,
  strike?: Asset,
): OfferAsset {
  return {
    asset,
    amount: 1,
    royalty: 0,
    nft_royalty: null,
    option_assets: underlying
      ? {
          underlying_asset: underlying,
          underlying_amount: 1000,
          strike_asset: strike ?? { ...underlying, revocation_address: null },
          strike_amount: 1000,
          expiration_seconds: 4_000_000_000,
        }
      : null,
    nft_metadata_updater_kind: null,
  };
}

describe('Assets', () => {
  it.each([
    [
      'a token',
      (address: string | null) => offerAsset(asset('token', address)),
    ],
    [
      'what an option holds',
      (address: string | null) =>
        offerAsset(asset('option', null), asset('token', address)),
    ],
    [
      'what it costs to exercise an option',
      (address: string | null) =>
        offerAsset(
          asset('option', null),
          asset('token', null),
          asset('token', address),
        ),
    ],
  ])('identifies the address that can take back %s', (_name, build) => {
    const renderAsset = (address: string | null) =>
      render(
        <I18nProvider i18n={i18n}>
          <Assets assets={[build(address)]} />
        </I18nProvider>,
      );

    renderAsset(null);
    expect(screen.queryByText(WARNING)).toBeNull();
    cleanup();

    renderAsset('xch1revoker');
    expect(screen.getAllByText(WARNING)).toHaveLength(1);
    expect(screen.getByText('xch1revoker')).toBeTruthy();
  });

  it('distinguishes the two revocation addresses on an option', () => {
    render(
      <I18nProvider i18n={i18n}>
        <Assets
          assets={[
            offerAsset(
              asset('option', null),
              asset('token', 'xch1backing'),
              asset('token', 'xch1strike'),
            ),
          ]}
        />
      </I18nProvider>,
    );
    expect(
      screen.getByText('Underlying Asset').parentElement?.textContent,
    ).toContain('xch1backing');
    expect(
      screen.getByText('Strike Asset').parentElement?.textContent,
    ).toContain('xch1strike');
  });
});
