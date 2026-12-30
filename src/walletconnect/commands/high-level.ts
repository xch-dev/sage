import { Amount, commands } from '@/bindings';
import { withHandleConfirmation } from '@/lib/handles';
import { isValidAssetId, normalizeAssetId } from '@/lib/utils';
import { useWalletState } from '@/state';
import { Params, Return } from '../commands';
import { HandlerContext } from '../handler';
import { NFTS_PAGE_SIZE } from '../limits';

export async function handleUpdateCat(
  params: Params<'chia_updateCat'>,
): Promise<Return<'chia_updateCat'>> {
  const assetId = normalizeAssetId(params.assetId);
  const { token } = await commands.getToken({ asset_id: assetId });

  // Only a CAT the wallet already knows can be labelled: this edits Sage's own
  // record of it, it does not add an asset the wallet has never seen.
  if (!token) {
    throw new Error(
      'This wallet does not hold that CAT yet, so there is nothing to label',
    );
  }

  // Fields the site left out keep what the wallet already has.
  await commands.updateCat({
    record: {
      ...token,
      name: params.name ?? token.name,
      ticker: params.ticker ?? token.ticker,
      icon_url: params.iconUrl ?? token.icon_url,
      description: params.description ?? token.description,
    },
  });

  return {};
}

export async function handleGetNfts(
  params: Params<'chia_getNfts'>,
): Promise<Return<'chia_getNfts'>> {
  const data = await commands.getNfts({
    limit: params.limit ?? NFTS_PAGE_SIZE,
    offset: params.offset ?? 0,
    collection_id: params.collectionId ?? null,
    // TODO: Add sort mode and include hidden to WalletConnect API?
    // Not adding for now to leave it open in the future to decide.
    sort_mode: 'name',
    include_hidden: true,
  });

  return {
    nfts: data.nfts.map((nft) => {
      return {
        name: nft.name,
        launcherId: nft.launcher_id,
        minterDid: nft.minter_did,
        ownerDid: nft.owner_did,
        collectionId: nft.collection_id,
        collectionName: nft.collection_name,
        createdHeight: nft.created_height,
        coinId: nft.coin_id,
        address: nft.address,
        royaltyAddress: nft.royalty_address,
        royaltyTenThousandths: nft.royalty_ten_thousandths,
        dataUris: nft.data_uris,
        dataHash: nft.data_hash,
        metadataUris: nft.metadata_uris,
        metadataHash: nft.metadata_hash,
        licenseUris: nft.license_uris,
        licenseHash: nft.license_hash,
        editionNumber: nft.edition_number,
        editionTotal: nft.edition_total,
      };
    }),
  };
}

export async function handleGetWalletBalances(
  params: Params<'chia_getWalletBalances'>,
): Promise<Return<'chia_getWalletBalances'>> {
  const requested = params.assetIds?.map((assetId) => {
    if (assetId === null) return null;

    const normalized = normalizeAssetId(assetId);

    if (!isValidAssetId(normalized)) {
      throw new Error(`Invalid asset ID: ${assetId}`);
    }

    // Sage stores XCH under the all-zero asset ID.
    return /^0+$/.test(normalized) ? null : normalized;
  });

  // `confirmed` is everything the wallet owns, including coins locked in
  // offers, matching chip0002_getAssetBalance. `spendable` is what it can
  // select for a new transaction or offer.
  const balance = (
    assetId: string | null,
    token: { balance: Amount; selectable_balance: Amount } | null,
  ) => ({
    assetId,
    confirmed: (token?.balance ?? 0).toString(),
    spendable: (token?.selectable_balance ?? 0).toString(),
  });

  // Read only the assets the dapp named, so the cost doesn't grow with every
  // CAT the wallet has seen.
  if (requested) {
    return {
      balances: await Promise.all(
        [...new Set(requested)].map(async (assetId) => {
          const { token } = await commands.getToken({ asset_id: assetId });
          return balance(assetId, token);
        }),
      ),
    };
  }

  const [{ token: xch }, { cats }] = await Promise.all([
    commands.getToken({ asset_id: null }),
    commands.getCats({}),
  ]);

  // XCH is always reported, even when the wallet is empty. The wallet also
  // remembers CATs it has spent all of, which it no longer holds, and CATs the
  // user hid, which a dapp only learns about by naming them.
  return {
    balances: [
      balance(null, xch),
      ...cats
        .filter((cat) => cat.visible)
        .map((cat) => balance(cat.asset_id, cat))
        .filter((entry) => entry.confirmed !== '0'),
    ],
  };
}

export async function handleSend(
  params: Params<'chia_send'>,
  context: HandlerContext,
): Promise<Return<'chia_send'>> {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  // A handle which changed since it was last sent to is only sent to once the
  // user confirms its new address.
  const assetId = params.assetId;

  if (assetId) {
    await withHandleConfirmation((confirmed_handles) =>
      commands.sendCat({
        asset_id: assetId,
        address: params.address,
        amount: params.amount,
        fee: params.fee ?? 0,
        memos: params.memos ?? [],
        auto_submit: true,
        confirmed_handles,
      }),
    );
  } else {
    await withHandleConfirmation((confirmed_handles) =>
      commands.sendXch({
        address: params.address,
        amount: params.amount,
        fee: params.fee ?? 0,
        memos: params.memos ?? [],
        auto_submit: true,
        confirmed_handles,
      }),
    );
  }

  return {};
}

export async function handleGetAddress(): Promise<Return<'chia_getAddress'>> {
  const address = useWalletState.getState().sync.receive_address;

  if (!address) {
    throw new Error(
      "The vault doesn't have an address until its creation is confirmed",
    );
  }

  return { address };
}

export async function handleSignMessageByAddress(
  params: Params<'chia_signMessageByAddress'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  return await commands.signMessageByAddress(params);
}

export async function handleBulkMintNfts(
  params: Params<'chia_bulkMintNfts'>,
  context: HandlerContext,
): Promise<Return<'chia_bulkMintNfts'>> {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  const response = await withHandleConfirmation((confirmed_handles) =>
    commands.bulkMintNfts({
      did_id: params.did,
      fee: params.fee ?? 0,
      auto_submit: true,
      confirmed_handles,
      mints: params.nfts.map((nft) => {
        if (nft.dataUris?.length && !nft.dataHash) {
          throw new Error('Data hash is required if data uris are provided');
        }

        if (nft.metadataUris?.length && !nft.metadataHash) {
          throw new Error(
            'Metadata hash is required if metadata uris are provided',
          );
        }

        if (nft.licenseUris?.length && !nft.licenseHash) {
          throw new Error(
            'License hash is required if license uris are provided',
          );
        }

        return {
          address: nft.address,
          data_hash: nft.dataHash,
          metadata_hash: nft.metadataHash,
          license_hash: nft.licenseHash,
          data_uris: nft.dataUris,
          metadata_uris: nft.metadataUris,
          license_uris: nft.licenseUris,
          royalty_address: nft.royaltyAddress,
          royalty_ten_thousandths: nft.royaltyTenThousandths,
          edition_number: nft.editionNumber,
          edition_total: nft.editionTotal,
        };
      }),
    }),
  );

  return {
    nftIds: response.nft_ids,
  };
}
