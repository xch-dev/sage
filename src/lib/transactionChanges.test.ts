import { Asset, OfferRecord, TransactionCoinRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { partialOfferCoinIds, transactionChanges } from './transactionChanges';

function coin(
  asset_id: string | null,
  amount: string | number,
  address_kind: TransactionCoinRecord['address_kind'] = 'own',
): TransactionCoinRecord {
  return {
    coin_id: `${asset_id}-${amount}-${address_kind}`,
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
    expect(
      partialOfferCoinIds(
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
    ).toEqual(new Set(['first', 'filled', 'current', 'cancelled']));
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

  it('finds the last coin of a cancelled offer from the last fill', () => {
    const first = coin('cat', 300, 'external');
    const second = coin('cat', 200, 'external');
    const last = coin('cat', 100, 'external');
    const cancelled = offer(first.coin_id, {
      coin_id: null,
      fills: [{ coin_id: first.coin_id }, { coin_id: second.coin_id }],
      total_offered_amount: 300,
      filled_offered_amount: 200,
    });
    const firstFill = {
      spent: [first],
      created: [coin('cat', 100), second],
    };
    const lastFill = {
      spent: [second],
      // Coins that aren't what's left of the offer, such as a fake one or a send in the same block.
      created: [
        coin('cat', 999, 'external'),
        coin(null, 100, 'external'),
        coin('cat', 100),
        last,
      ],
    };
    const cancel = {
      spent: [last],
      created: [coin('cat', 100), coin('cat', 50, 'external')],
    };

    const ids = partialOfferCoinIds([cancelled], [cancel, lastFill, firstFill]);
    expect([...ids]).toEqual([first.coin_id, second.coin_id, last.coin_id]);
  });
});
