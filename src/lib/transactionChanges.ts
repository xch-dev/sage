import {
  Asset,
  OfferRecord,
  PartialOfferSummary,
  TransactionCoinRecord,
} from '@/bindings';
import BigNumber from 'bignumber.js';

export interface AssetChange {
  asset: Asset;
  /** What the wallet gained, or lost if it's negative, in mojos. */
  amount: BigNumber;
}

export type TransactionDirection =
  | 'sent'
  | 'received'
  | 'mixed'
  /** The wallet's own coins went back to it. */
  | 'moved'
  /** None of the coins are the wallet's, such as when a recipient collects a coin that was sent
   *  with a take-back window. */
  | 'unaffected';

interface TransactionCoins {
  spent: TransactionCoinRecord[];
  created: TransactionCoinRecord[];
}

/**
 * How a transaction changed what the wallet holds. Coins that went back to the wallet cancel out,
 * and an asset that didn't change is left out. Tokens and collectibles come before XCH, which is
 * often only the network fee.
 *
 * `offerCoinIds` are the coins that the wallet's partial offers are locked in, from
 * {@link partialOfferCoinIds}. They have no address of the wallet's, but still count as its own.
 */
export function transactionChanges(
  transaction: TransactionCoins,
  offerCoinIds: ReadonlySet<string>,
): { changes: AssetChange[]; direction: TransactionDirection } {
  const isOwn = (coin: TransactionCoinRecord) =>
    !isExternal(coin) || offerCoinIds.has(coin.coin_id);
  const created = transaction.created.filter(isOwn);
  const spent = transaction.spent.filter(isOwn);

  const totals = new Map<string | null, AssetChange>();

  const add = (asset: Asset, amount: BigNumber) => {
    const change = totals.get(asset.asset_id);
    totals.set(asset.asset_id, {
      asset,
      amount: change ? change.amount.plus(amount) : amount,
    });
  };

  for (const coin of created) add(coin.asset, BigNumber(coin.amount));
  for (const coin of spent) add(coin.asset, BigNumber(coin.amount).negated());

  const changes = [...totals.values()]
    .filter(({ amount }) => !amount.isZero())
    .sort(
      (a, b) =>
        Number(a.asset.asset_id === null) - Number(b.asset.asset_id === null),
    );

  return {
    changes,
    direction:
      created.length + spent.length === 0 ? 'unaffected' : direction(changes),
  };
}

function direction(changes: AssetChange[]): TransactionDirection {
  if (changes.length === 0) return 'moved';
  if (changes.every(({ amount }) => amount.isPositive())) return 'received';
  if (changes.every(({ amount }) => amount.isNegative())) return 'sent';
  return 'mixed';
}

/** Whether a transaction has coins that only {@link partialOfferCoinIds} can tell apart. */
export function hasExternalCoins({ spent, created }: TransactionCoins) {
  return spent.some(isExternal) || created.some(isExternal);
}

function isExternal(coin: TransactionCoinRecord) {
  return coin.address_kind === 'external';
}

/**
 * The coins that the given partial offers were locked in: the first one, the ones that were filled,
 * and the one that holds what's left. Unverified offers are left out, like in the wallet's balance,
 * since anyone can make a coin that claims to be one of its offers.
 */
export function partialOfferCoinIds(
  offers: OfferRecord[],
  transactions: TransactionCoins[],
): Set<string> {
  const ids = new Set<string>();

  for (const { offer_id, summary } of offers) {
    const { partial } = summary;
    if (!partial?.is_verified) continue;

    // A partial offer's ID is the ID of its first coin.
    ids.add(offer_id);
    for (const fill of partial.fills) ids.add(fill.coin_id);

    const last = partial.coin_id ?? cancelledCoinId(partial, transactions);
    if (last) ids.add(last);
  }

  return ids;
}

/**
 * The last coin of an offer that was partly filled and then cancelled. It isn't in the offer's
 * record, but the last fill made it with exactly what was left.
 */
function cancelledCoinId(
  { fills, total_offered_amount, filled_offered_amount }: PartialOfferSummary,
  transactions: TransactionCoins[],
): string | undefined {
  const left = BigNumber(total_offered_amount).minus(filled_offered_amount);
  if (fills.length === 0 || left.isZero()) return undefined;

  const filledId = fills[fills.length - 1].coin_id;

  for (const { spent, created } of transactions) {
    const filled = spent.find((coin) => coin.coin_id === filledId);
    if (!filled) continue;

    return created.find(
      (coin) =>
        isExternal(coin) &&
        coin.asset.asset_id === filled.asset.asset_id &&
        left.eq(coin.amount),
    )?.coin_id;
  }

  return undefined;
}
