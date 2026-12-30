// @vitest-environment jsdom
import type { OfferAsset, OfferSummary } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import {
  TakeOfferAmounts,
  takeOfferAmounts,
  unverifiedTrade,
} from './TakeOfferAmounts';

vi.mock('@/hooks/useErrors', () => ({
  useErrors: () => ({ addError: vi.fn() }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async () => vi.fn()),
}));

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});
afterEach(cleanup);

function token(
  amount: number | string,
  royalty: number,
  id: string | null = null,
): OfferAsset {
  return {
    asset: {
      asset_id: id,
      kind: 'token',
      name: id ? 'Example' : 'Chia',
      ticker: id ? 'EXM' : 'XCH',
      precision: id ? 3 : 12,
      icon_url: null,
      description: null,
      is_sensitive_content: false,
      is_visible: true,
      revocation_address: null,
    },
    amount,
    royalty,
    nft_royalty: null,
    option_assets: null,
    nft_metadata_updater_kind: null,
  };
}

const nft: OfferAsset = {
  ...token(1, 0),
  asset: {
    ...token(1, 0).asset,
    kind: 'nft',
    name: 'Demo NFT',
    ticker: null,
    asset_id: 'nft1example',
  },
};
function trade(ask: number, royalty: number): OfferSummary {
  return {
    maker: [token(1000, 30), nft],
    taker: [token(ask, royalty), nft],
    fee: 0,
    expiration_height: null,
    expiration_timestamp: null,
  };
}

function verifiedAmounts(summary: OfferSummary) {
  const amounts = takeOfferAmounts(summary);
  if (amounts === null) throw new Error('Expected verified trade amounts');
  return amounts;
}

describe('taking an aggregate offer', () => {
  it.each([
    [500, 15, 'You receive', '0.000000000485'],
    [980, 29, 'You pay', '0.000000000009'],
  ] as const)(
    'shows the net trade when the ask is %s',
    (ask, royalty, heading, amount) => {
      const summary = trade(ask, royalty);
      const amounts = verifiedAmounts(summary);
      render(
        <I18nProvider i18n={i18n}>
          <TakeOfferAmounts amounts={amounts} catPresence={{}} />
        </I18nProvider>,
      );
      expect(screen.getByText(heading)).toBeTruthy();
      expect(
        screen.queryByText(heading === 'You pay' ? 'You receive' : 'You pay'),
      ).toBeNull();
      expect(screen.getByText(amount, { exact: false })).toBeTruthy();
      expect(screen.getByText('Pass-through NFTs')).toBeTruthy();
      expect(screen.getAllByText('Demo NFT')).toHaveLength(1);
      expect(amounts.paying).toEqual(ask === 500 ? [] : [token('9', 0)]);
      expect(amounts.receiving).toEqual(ask === 500 ? [token('485', 0)] : []);
      expect(summary.maker[0].royalty).toBe(30);
    },
  );

  it('shows each royalty under the payer who covers it', () => {
    render(
      <I18nProvider i18n={i18n}>
        <TakeOfferAmounts
          amounts={verifiedAmounts(trade(500, 15))}
          catPresence={{}}
        />
      </I18nProvider>,
    );
    const breakdown = screen.getByText('Royalty breakdown');
    breakdown.click();
    const details = breakdown.closest('details');
    expect(details?.open).toBe(true);
    const [taker, maker] =
      details?.textContent?.split('Paid by the maker to the creator') ?? [];
    expect(taker).toContain('Paid by you, already included above');
    expect(taker).toContain('0.000000000015');
    expect(maker).toContain('0.00000000003');
  });

  it('keeps royalty-only CAT payments distinct from XCH and accounts exactly above the safe integer bound', () => {
    const summary = trade(500, 15);
    summary.maker.push(token('9007199254740993', 8, 'cat1'));
    summary.taker.push(
      token('9007199254740992', 0, 'cat1'),
      token(0, 10, 'cat2'),
    );
    const amounts = verifiedAmounts(summary);
    expect(amounts.receiving).toContainEqual(token('1', 0, 'cat1'));
    expect(amounts.paying).toEqual([token('10', 0, 'cat2')]);
  });

  it('withholds a trade involving a revocable token on either side', () => {
    for (const side of ['maker', 'taker'] as const) {
      const summary = trade(500, 15);
      const revocable = token(1, 0, 'cat');
      revocable.asset.revocation_address = 'revoker';
      summary[side].push(revocable);
      expect(takeOfferAmounts(summary)).toBeNull();
      expect(unverifiedTrade(summary)).toBe(true);
    }
  });

  it('nets the offered payment against a taker-only royalty without forwarding the NFT', () => {
    const summary = trade(1000, 30);
    summary.maker = [token(100, 0), nft];
    summary.taker = [token(1000, 30)];
    expect(takeOfferAmounts(summary)).toMatchObject({
      paying: [token('930', 0)],
      receiving: [nft],
      passThrough: [],
    });
    summary.maker = [token(1, 0, 'cat'), nft];
    summary.taker = [token(0, 300, 'cat')];
    expect(takeOfferAmounts(summary)?.paying).toEqual([token('299', 0, 'cat')]);
    summary.maker[0].asset.revocation_address = 'revoker';
    expect(unverifiedTrade(summary)).toBe(true);
    expect(takeOfferAmounts(summary)).toBeNull();
  });

  it('does not treat partial quotes as aggregate receipts', () => {
    const summary = trade(500, 15);
    summary.partial = { is_verified: true } as NonNullable<
      OfferSummary['partial']
    >;
    expect(takeOfferAmounts(summary)).toBeNull();
  });

  it('preserves the last mojo on large payments', () => {
    const summary = trade(500, 15);
    summary.maker[0].amount = '100000000000000516';
    render(
      <I18nProvider i18n={i18n}>
        <TakeOfferAmounts amounts={verifiedAmounts(summary)} catPresence={{}} />
      </I18nProvider>,
    );
    expect(
      screen.getByText('100,000.000000000001', { exact: false }),
    ).toBeTruthy();
  });

  it('keeps a zero-net trade distinct from an ordinary offer', () => {
    const summary = trade(971, 29);
    expect(takeOfferAmounts(summary)).toMatchObject({
      paying: [],
      receiving: [],
      passThrough: [nft],
    });
    summary.maker = [token(1000, 0)];
    summary.taker = [nft];
    expect(takeOfferAmounts(summary)).toBeNull();
  });
});
