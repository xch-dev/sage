import { commands } from '@/bindings';
import { canDeleteOffer } from '@/lib/partialOffers';
import { Params } from '../commands';
import { HandlerContext } from '../handler';

export async function handleCreateOffer(
  params: Params<'chia_createOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  const data = await commands.makeOffer({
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
    expires_at_second: null,
  });

  return {
    offer: data.offer,
    id: data.offer_id,
  };
}

export async function handleCreatePartialOffer(
  params: Params<'chia_createPartialOffer'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  // Without a hidden puzzle hash, the wallet decides whether the requested CAT
  // is revocable from what it knows about the CAT. The approval dialog shows
  // that and adds it to the request, so a CAT that is revocable here wasn't
  // shown as one.
  if (
    params.requestAsset.assetId !== '' &&
    !params.requestAsset.hiddenPuzzleHash
  ) {
    const { token } = await commands.getToken({
      asset_id: params.requestAsset.assetId,
    });

    if (token?.revocation_address) {
      throw new Error(
        'The requested asset is revocable, which changed while the request was being reviewed',
      );
    }
  }

  const data = await commands.makePartialOffer({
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
