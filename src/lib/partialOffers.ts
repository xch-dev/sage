import { OfferRecord, OfferSummary, PartialOfferSummary } from '@/bindings';
import { Assets } from '@/state';
import BigNumber from 'bignumber.js';

export function isPartialOffer(record: OfferRecord): boolean {
  return record.kind === 'partial';
}

/**
 * Whether the offer is a partial offer that was found on chain, whose terms
 * aren't known until it's imported or filled. What it requests, and how much
 * of it has been taken, can't be shown as amounts until then.
 */
export function hasUnknownTerms(summary: OfferSummary): boolean {
  return summary.partial?.is_verified === false;
}

/**
 * Whether the offer can be cancelled on chain. A partial offer keeps its funds
 * after it expires, so it can still be cancelled then, but only once its terms
 * are known.
 */
export function canCancelOffer(record: OfferRecord): boolean {
  const partial = record.summary.partial;

  if (!partial) return record.status === 'active';

  return (
    (record.status === 'active' || record.status === 'expired') &&
    partial.is_verified &&
    partial.coin_id !== null
  );
}

/**
 * Whether the offer can be removed from the wallet. A partial offer is how the
 * wallet gets its funds back, so it stays for as long as it holds any. One
 * whose terms aren't known can't be cancelled anyway, so it can be removed.
 */
export function canDeleteOffer(record: OfferRecord): boolean {
  if (!isPartialOffer(record)) return true;
  if (hasUnknownTerms(record.summary)) return true;

  return record.status === 'completed' || record.status === 'cancelled';
}

/** Whether anything that's left of a partial offer can be taken. */
export function canBeFilled(partial: PartialOfferSummary): boolean {
  return (
    partial.is_verified &&
    BigNumber(partial.remaining_requested_amount ?? 0).gt(0)
  );
}

/**
 * What an offer trades from now on. The summary of a partial offer has the
 * amounts it was made with, some of which may have been taken since.
 */
export function remainingTrade({
  maker,
  taker,
  partial,
}: OfferSummary): Pick<OfferSummary, 'maker' | 'taker'> {
  if (!partial) return { maker, taker };

  return {
    maker: maker.map((offered) => ({
      ...offered,
      amount: partial.remaining_offered_amount,
    })),
    taker: taker.map((requested) => ({
      ...requested,
      amount: partial.remaining_requested_amount ?? 0,
    })),
  };
}

/** How much of what a partial offer held has been taken, from 0 to 1. */
export function partialFillFraction(partial: PartialOfferSummary): number {
  const total = BigNumber(partial.total_offered_amount);

  if (total.isZero()) return 0;

  return Math.min(
    1,
    BigNumber(partial.filled_offered_amount).dividedBy(total).toNumber(),
  );
}

/** How much of a partial offer has been taken, as a whole percentage. */
export function partialFillPercent(partial: PartialOfferSummary): number {
  return Math.floor(partialFillFraction(partial) * 100);
}

/**
 * The amount of the offered asset that paying `requested` mojos of the
 * requested asset takes, or null if the offer's terms aren't known.
 */
export function partialOfferedAmount(
  partial: PartialOfferSummary,
  requested: BigNumber,
): BigNumber | null {
  if (partial.price_numerator === null || partial.price_denominator === null) {
    return null;
  }

  return requested
    .multipliedBy(partial.price_numerator)
    .dividedToIntegerBy(partial.price_denominator);
}

/**
 * The single token on each side of an offer being made, when it trades one
 * token for a different one. NFT and option rows that haven't been filled in
 * don't count.
 */
export function offerSwapTokens(offered: Assets, requested: Assets) {
  const onlyToken = (assets: Assets) =>
    assets.tokens.length === 1 &&
    assets.nfts.filter((nft) => nft).length === 0 &&
    assets.options.filter((option) => option).length === 0
      ? assets.tokens[0]
      : null;

  const offeredToken = onlyToken(offered);
  const requestedToken = onlyToken(requested);
  if (
    !offeredToken ||
    !requestedToken ||
    offeredToken.asset_id === requestedToken.asset_id
  ) {
    return null;
  }
  return { offered: offeredToken, requested: requestedToken };
}

/**
 * Whether the assets can be made into a partial offer, which trades one token
 * for a different one.
 */
export function canBePartialOffer(offered: Assets, requested: Assets): boolean {
  return offerSwapTokens(offered, requested) !== null;
}
