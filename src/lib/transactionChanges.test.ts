import { Asset, TransactionCoinRecord } from '@/bindings';
import { describe, expect, it } from 'vitest';
import { transactionChanges, transactionDirection } from './transactionChanges';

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
) {
  const result = transactionChanges({ spent, created });
  return {
    amounts: result.map(({ asset, amount }) => [
      asset.asset_id,
      amount.toFixed(),
    ]),
    direction: transactionDirection(result),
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
      direction: 'none',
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

  it('keeps amounts too large for a number exact', () => {
    expect(
      changes([coin(null, '18446744073709551615')], [coin(null, 1)]).amounts,
    ).toEqual([[null, '-18446744073709551614']]);
  });
});
