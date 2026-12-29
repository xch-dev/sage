import {
  commands,
  OfferAsset,
  OfferRecord,
  PartialOfferSummary,
} from '@/bindings';
import { canDeleteOffer } from '@/lib/partialOffers';
import { Params, Return } from '../commands';
import { WalletConnectError } from '../errors';
import { assertNotExpired } from '../expiry';
import { HandlerContext } from '../handler';
import { OFFERS_PAGE } from '../limits';

/** Whether it's a CAT, and the request doesn't say whether it's revocable. */
export function hasUnknownTerms(asset: {
  assetId: string;
  hiddenPuzzleHash?: string;
}) {
  return (
    asset.assetId !== '' &&
    !/^(nft|option)1/i.test(asset.assetId) &&
    !asset.hiddenPuzzleHash
  );
}

/**
 * Without a hidden puzzle hash, the wallet decides whether a requested CAT is
 * revocable from what it knows about the CAT. The approval dialog shows that
 * and adds it to the request, so a CAT that is revocable here wasn't shown as
 * one.
 */
async function assertKnownTerms(
  assets: { assetId: string; hiddenPuzzleHash?: string }[],
) {
  for (const { assetId } of assets.filter(hasUnknownTerms)) {
    const { token } = await commands.getToken({ asset_id: assetId });

    if (token?.revocation_address) {
      throw new Error(
        'The requested asset is revocable, which changed while the request was being reviewed',
      );
    }
  }
}

export async function handleCreateOffer(
  params: Params<'chia_createOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  // Signing in can take long enough for the offer to expire.
  assertNotExpired(params.expiresAt);

  await assertKnownTerms(params.requestAssets);

  const data = await commands.makeOffer({
    require_explicit_terms: true,
    reserve_coins: context.reserveCoins ?? false,
    fee: params.fee ?? 0,
    offered_assets: params.offerAssets.map((asset) => ({
      asset_id: asset.assetId === '' ? null : asset.assetId,
      hidden_puzzle_hash: asset.hiddenPuzzleHash,
      amount: asset.amount,
    })),
    requested_assets: params.requestAssets.map((asset) => ({
      asset_id: asset.assetId === '' ? null : asset.assetId,
      hidden_puzzle_hash: asset.hiddenPuzzleHash,
      amount: asset.amount,
    })),
    expires_at_second: params.expiresAt ?? null,
    ...(params.preSplitFee !== undefined && {
      pre_split_fee: params.preSplitFee,
      pre_split_fee_per_cost: null,
    }),
  });

  return {
    offer: data.offer,
    id: data.offer_id,
    ...(data.pre_split_transaction_id && {
      preSplitTransactionId: data.pre_split_transaction_id,
    }),
  };
}

export async function handleCreatePartialOffer(
  params: Params<'chia_createPartialOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  // Signing in can take long enough for the offer to expire.
  assertNotExpired(params.expiresAt);

  await assertKnownTerms([params.requestAsset]);

  const data = await commands.makePartialOffer({
    require_explicit_terms: true,
    offered_asset: {
      asset_id:
        params.offerAsset.assetId === '' ? null : params.offerAsset.assetId,
      hidden_puzzle_hash: params.offerAsset.hiddenPuzzleHash,
      amount: params.offerAsset.amount,
    },
    requested_asset: {
      asset_id:
        params.requestAsset.assetId === '' ? null : params.requestAsset.assetId,
      hidden_puzzle_hash: params.requestAsset.hiddenPuzzleHash,
      amount: params.requestAsset.amount,
    },
    min_requested_amount: params.minRequestAmount ?? null,
    required_fee: params.requiredFee ?? null,
    expires_at_second: params.expiresAt ?? null,
    fee: params.fee ?? 0,
  });

  return {
    offer: data.offer,
    id: data.offer_id,
    transactionId: data.transaction_id,
  };
}

export async function handleImportOffer(params: Params<'chia_importOffer'>) {
  const data = await commands.importOffer({ offer: params.offer });

  return { id: data.offer_id };
}

export async function handleTakeOffer(
  params: Params<'chia_takeOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  // A partial offer is only taken for the amount that was approved. The
  // approval dialog fills in what's left when the site gives no amount, so
  // that it isn't worked out again from what's left by now.
  if (params.amount === undefined) {
    const { offer } = await commands.viewOffer({ offer: params.offer });

    if (offer.partial) {
      throw new Error(
        'The amount to take of the partial offer has to be approved first',
      );
    }
  }

  const data = await commands.takeOffer({
    offer: params.offer,
    fee: params.fee ?? 0,
    amount: params.amount ?? null,
    auto_submit: true,
  });

  return { id: data.transaction_id };
}

export async function handleCancelOffer(
  params: Params<'chia_cancelOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  if (params.offChain) {
    // Deleting a missing offer succeeds silently, so check that it exists first.
    const { offer } = await commands.getOffer({ offer_id: params.id });

    // A partial offer's funds are on chain, so deleting it would hide them.
    if (!canDeleteOffer(offer)) {
      throw new Error(
        'A partial offer holds its funds on chain, so it can only be cancelled on chain',
      );
    }

    await commands.deleteOffer({ offer_id: params.id });
    return {};
  }

  await commands.cancelOffer({
    offer_id: params.id,
    fee: params.fee ?? 0,
    auto_submit: true,
  });

  return {};
}

function toOfferAsset({ asset, amount, royalty, nft_royalty }: OfferAsset) {
  // For an NFT, the backend stores its royalty rate where other assets have a
  // payment, so the rate is passed on separately.
  const isNft = asset.kind === 'nft';

  return {
    assetId: asset.asset_id,
    kind: asset.kind,
    name: asset.name,
    ticker: asset.ticker,
    precision: asset.precision,
    amount: amount.toString(),
    royalty: isNft ? '0' : royalty.toString(),
    royaltyBasisPoints: isNft
      ? (nft_royalty?.royalty_basis_points ?? Number(royalty))
      : null,
    revocationAddress: asset.revocation_address,
  };
}

function toPartialOffer(partial: PartialOfferSummary) {
  const amount = (value: string | number | null) =>
    value === null ? null : value.toString();

  return {
    coinId: partial.coin_id,
    isVerified: partial.is_verified,
    totalOfferedAmount: partial.total_offered_amount.toString(),
    remainingOfferedAmount: partial.remaining_offered_amount.toString(),
    filledOfferedAmount: partial.filled_offered_amount.toString(),
    filledRequestedAmount: partial.filled_requested_amount.toString(),
    remainingRequestedAmount: amount(partial.remaining_requested_amount),
    minRequestedAmount: amount(partial.min_requested_amount),
    requiredFee: amount(partial.required_fee),
    priceNumerator: amount(partial.price_numerator),
    priceDenominator: amount(partial.price_denominator),
    fills: partial.fills.map((fill) => ({
      coinId: fill.coin_id,
      requestedAmount: fill.requested_amount.toString(),
      offeredAmount: fill.offered_amount.toString(),
      height: fill.height,
      timestamp: fill.timestamp,
    })),
  };
}

function toOfferRecord(
  record: OfferRecord,
  includeOfferData: boolean,
): Return<'chia_getOfferRecord'> {
  return {
    id: record.offer_id,
    kind: record.kind ?? 'normal',
    status: record.status,
    creationTimestamp: record.creation_timestamp,
    expirationHeight: record.summary.expiration_height,
    expirationTimestamp: record.summary.expiration_timestamp,
    fee: record.summary.fee.toString(),
    offered: record.summary.maker.map(toOfferAsset),
    requested: record.summary.taker.map(toOfferAsset),
    partial: record.summary.partial
      ? toPartialOffer(record.summary.partial)
      : null,
    ...(includeOfferData && record.offer ? { offer: record.offer } : {}),
  };
}

export async function handleGetAllOffers(
  params: Params<'chia_getAllOffers'>,
): Promise<Return<'chia_getAllOffers'>> {
  const data = await commands.getOffers({
    offset: params?.offset ?? 0,
    limit: params?.limit ?? OFFERS_PAGE.default,
    status: params?.status ?? null,
    kind: params?.kind ?? null,
    sort_mode: params?.sortMode ?? null,
    ascending: params?.ascending ?? false,
  });

  // The user approved sharing the signed offers before this ran.
  const includeOfferData = params?.includeOfferData ?? false;

  return {
    offers: data.offers.map((record) =>
      toOfferRecord(record, includeOfferData),
    ),
    total: data.total,
  };
}

export async function handleGetOfferRecord(
  params: Params<'chia_getOfferRecord'>,
): Promise<Return<'chia_getOfferRecord'>> {
  try {
    const { offer } = await commands.getOffer({ offer_id: params.id });
    return toOfferRecord(offer, params.includeOfferData ?? false);
  } catch (error) {
    // The site may be checking offers it made earlier, so it gets a code it
    // can rely on when the wallet no longer has one.
    if (
      typeof error === 'object' &&
      error !== null &&
      'kind' in error &&
      error.kind === 'not_found'
    ) {
      throw new WalletConnectError(
        'reason' in error && typeof error.reason === 'string'
          ? error.reason
          : 'Offer not found',
        'not_found',
      );
    }
    throw error;
  }
}
