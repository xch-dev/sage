import { Asset, TransactionCoinRecord } from '@/bindings';
import BigNumber from 'bignumber.js';

export interface AssetChange {
  asset: Asset;
  /** What the wallet gained, or lost if it's negative, in mojos. */
  amount: BigNumber;
}

export type TransactionDirection = 'sent' | 'received' | 'mixed' | 'none';

/**
 * How a transaction changed what the wallet holds. Coins that went back to the wallet cancel out,
 * and an asset that didn't change is left out. Tokens and collectibles come before XCH, which is
 * often only the network fee.
 */
export function transactionChanges({
  spent,
  created,
}: {
  spent: TransactionCoinRecord[];
  created: TransactionCoinRecord[];
}): AssetChange[] {
  const changes = new Map<string | null, AssetChange>();

  const add = ({ asset }: TransactionCoinRecord, amount: BigNumber) => {
    const change = changes.get(asset.asset_id);
    changes.set(asset.asset_id, {
      asset,
      amount: change ? change.amount.plus(amount) : amount,
    });
  };

  for (const coin of created) add(coin, BigNumber(coin.amount));
  for (const coin of spent) add(coin, BigNumber(coin.amount).negated());

  return [...changes.values()]
    .filter(({ amount }) => !amount.isZero())
    .sort(
      (a, b) =>
        Number(a.asset.asset_id === null) - Number(b.asset.asset_id === null),
    );
}

export function transactionDirection(
  changes: AssetChange[],
): TransactionDirection {
  if (changes.length === 0) return 'none';
  if (changes.every(({ amount }) => amount.isPositive())) return 'received';
  if (changes.every(({ amount }) => amount.isNegative())) return 'sent';
  return 'mixed';
}
