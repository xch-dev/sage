import { Asset, OfferRecord, TransactionCoinRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { partialOfferCoinIds, transactionChanges } from './transactionChanges';

function coin(
  asset_id: string | null,
  amount: string | number,
  address_kind: TransactionCoinRecord['address_kind'] = 'own',
): TransactionCoinRecord {
  return {
    coin_id: `${asset_id}-${amount}`,
    amount,
    address: null,
    address_kind,
    asset: { asset_id, kind: 'token' } as Asset,
  };
}

function changes(
  spent: TransactionCoinRecord[],
  created: TransactionCoinRecord[],
  offerCoinIds: string[] = [],
) {
  const result = transactionChanges({ spent, created }, new Set(offerCoinIds));
  return {
    amounts: result.changes.map(({ asset, amount }) => [
      asset.asset_id,
      amount.toFixed(),
    ]),
    direction: result.direction,
  };
}

describe('transactionChanges', () => {
  it('takes change that came back out of what was sent', () => {
    expect(changes([coin(null, 100)], [coin(null, 70)])).toEqual({
      amounts: [[null, '-30']],
      direction: 'sent',
    });
  });

  it('adds up everything received', () => {
    expect(changes([], [coin(null, 5), coin(null, 6)])).toEqual({
      amounts: [[null, '11']],
      direction: 'received',
    });
  });

  it('puts a token before the XCH that paid its fee', () => {
    expect(
      changes([coin(null, 10), coin('cat', 500)], [coin(null, 9)]),
    ).toEqual({
      amounts: [
        ['cat', '-500'],
        [null, '-1'],
      ],
      direction: 'sent',
    });
  });

  it('tells a trade from a send', () => {
    expect(changes([coin(null, 10)], [coin('cat', 500)]).direction).toBe(
      'mixed',
    );
  });

  it('leaves out assets that only moved within the wallet', () => {
    expect(changes([coin('nft', 1)], [coin('nft', 1)])).toEqual({
      amounts: [],
      direction: 'moved',
    });
  });

  it('counts a send that can still be taken back as sent', () => {
    expect(
      changes([coin(null, 100)], [coin(null, 30, 'external'), coin(null, 70)]),
    ).toEqual({ amounts: [[null, '-30']], direction: 'sent' });
  });

  it('counts a coin that was taken back as received', () => {
    expect(changes([coin(null, 30, 'external')], [coin(null, 30)])).toEqual({
      amounts: [[null, '30']],
      direction: 'received',
    });
  });

  it("says nothing of the wallet's changed when a recipient collects a send", () => {
    expect(changes([coin(null, 30, 'external')], [])).toEqual({
      amounts: [],
      direction: 'unaffected',
    });
  });

  describe('with a partial offer', () => {
    const locked = coin('cat', 300, 'external');

    it("still counts what's locked in it as the wallet's", () => {
      const transaction = [
        [coin('cat', 1000)],
        [locked, coin('cat', 700)],
      ] as const;
      expect(
        changes([...transaction[0]], [...transaction[1]], [locked.coin_id]),
      ).toEqual({ amounts: [], direction: 'moved' });
      expect(changes([...transaction[0]], [...transaction[1]])).toEqual({
        amounts: [['cat', '-300']],
        direction: 'sent',
      });
    });

    it('counts a cancelled one as moved back', () => {
      expect(
        changes([locked], [coin('cat', 300)], [locked.coin_id]).direction,
      ).toBe('moved');
    });

    it('takes off what a fill took', () => {
      const left = coin('cat', 200, 'external');
      expect(
        changes(
          [locked],
          [left, coin(null, 5)],
          [locked.coin_id, left.coin_id],
        ),
      ).toEqual({
        amounts: [
          ['cat', '-100'],
          [null, '5'],
        ],
        direction: 'mixed',
      });
    });
  });

  it('keeps amounts too large for a number exact', () => {
    expect(
      changes([coin(null, '18446744073709551615')], [coin(null, 1)]).amounts,
    ).toEqual([[null, '-18446744073709551614']]);
  });
});

describe('partialOfferCoinIds', () => {
  const offer = (offer_id: string, partial: object | null) =>
    ({
      offer_id,
      summary: { partial: partial && { is_verified: true, ...partial } },
    }) as OfferRecord;

  it('has the first, filled and current coins of partial offers only', () => {
    expect([
      ...partialOfferCoinIds(
        [
          offer('first', {
            coin_id: 'current',
            fills: [{ coin_id: 'filled' }],
          }),
          offer('cancelled', { coin_id: null, fills: [] }),
          offer('normal', null),
        ],
        [],
      ),
    ]).toEqual(['first', 'current', 'filled', 'cancelled']);
  });

  it('leaves out an offer that may not be real, and what comes from it', () => {
    const [fake, next] = [
      coin(null, 500, 'external'),
      coin(null, 400, 'external'),
    ];
    const ids = partialOfferCoinIds(
      [
        offer(fake.coin_id, {
          is_verified: false,
          coin_id: fake.coin_id,
          fills: [],
        }),
      ],
      [{ spent: [fake], created: [next] }],
    );
    expect(ids.size).toBe(0);
  });

  it('finds the last coin of a cancelled offer from the fill that made it', () => {
    const [first, last] = [
      coin('cat', 300, 'external'),
      coin('cat', 200, 'external'),
    ];
    const cancel = { spent: [last], created: [coin('cat', 201)] };
    const fill = {
      spent: [first],
      created: [last, coin(null, 5), coin(null, 6, 'external')],
    };
    const send = {
      spent: [coin('cat', 9)],
      created: [coin('cat', 8, 'external')],
    };
    const cancelled = offer(first.coin_id, { coin_id: null, fills: [] });

    expect([...partialOfferCoinIds([cancelled], [cancel, fill, send])]).toEqual(
      [first.coin_id, last.coin_id],
    );
  });
});
