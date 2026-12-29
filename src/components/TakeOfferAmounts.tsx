import type { OfferAsset, OfferSummary } from '@/bindings';
import { Assets, type CatPresence } from '@/components/Assets';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';

function royalties(assets: OfferAsset[]) {
  return assets
    .filter(
      ({ asset, royalty }) =>
        asset.kind === 'token' && BigNumber(royalty).gt(0),
    )
    .map((entry) => ({ ...entry, amount: entry.royalty, royalty: 0 }));
}

function tradeDetails(summary: OfferSummary) {
  if (summary.partial) return null;
  const { maker, taker } = summary;
  const requestedNfts = new Set(
    taker
      .filter(({ asset }) => asset.kind === 'nft')
      .map(({ asset }) => asset.asset_id),
  );
  const passThrough = maker.filter(
    ({ asset }) =>
      asset.kind === 'nft' &&
      asset.asset_id !== null &&
      requestedNfts.has(asset.asset_id),
  );
  const makerRoyalties = royalties(maker);
  const requestedTokens = new Set(
    taker
      .filter(({ asset }) => asset.kind === 'token')
      .map(({ asset }) => asset.asset_id),
  );
  const nftTrade =
    requestedNfts.size > 0 || maker.some(({ asset }) => asset.kind === 'nft');
  const overlap =
    nftTrade &&
    maker.some(
      ({ asset }) =>
        asset.kind === 'token' && requestedTokens.has(asset.asset_id),
    );
  if (!passThrough.length && !makerRoyalties.length && !overlap) return null;

  return { passThrough, makerRoyalties };
}

export function unverifiedTrade(summary: OfferSummary) {
  return (
    [...summary.maker, ...summary.taker].some(
      ({ asset }) => asset.kind === 'token' && asset.revocation_address != null,
    ) && tradeDetails(summary) !== null
  );
}

export function UnverifiedTradeWarning() {
  return (
    <p role='alert'>
      <Trans>
        Sage cannot verify the payment for this NFT trade involving a revocable
        token. You cannot take this offer.
      </Trans>
    </p>
  );
}

/** What changes hands for the taker, before their separate network fee. */
export function takeOfferAmounts(summary: OfferSummary) {
  const details = tradeDetails(summary);
  if (!details || unverifiedTrade(summary)) return null;
  const { maker, taker } = summary;
  const { passThrough, makerRoyalties } = details;
  const forwarded = new Set(passThrough.map(({ asset }) => asset.asset_id));
  const retained = ({ asset }: OfferAsset) =>
    asset.kind !== 'token' &&
    !(asset.kind === 'nft' && forwarded.has(asset.asset_id));
  const paying = taker.filter(retained);
  const receiving = maker.filter(retained);

  // The maker's royalty goes directly to the creator. Only the taker's
  // royalty reduces their balance. Match tokens by ID, never by ticker.
  const tokens = new Map<string | null, OfferAsset>();
  for (const entry of maker) {
    if (entry.asset.kind === 'token') tokens.set(entry.asset.asset_id, entry);
  }
  for (const entry of taker) {
    if (entry.asset.kind !== 'token') continue;
    const id = entry.asset.asset_id;
    const amount = BigNumber(tokens.get(id)?.amount ?? 0)
      .minus(entry.amount)
      .minus(entry.royalty);
    tokens.set(id, { ...entry, amount: amount.toFixed() });
  }
  for (const entry of tokens.values()) {
    const amount = BigNumber(entry.amount);
    if (amount.isZero()) continue;
    const side = amount.isNegative() ? paying : receiving;
    side.push({ ...entry, amount: amount.abs().toFixed(), royalty: 0 });
  }
  return {
    paying,
    receiving,
    passThrough,
    makerRoyalties,
    takerRoyalties: royalties(taker),
  };
}

export function TakeOfferAmounts({
  amounts,
  catPresence,
}: {
  amounts: NonNullable<ReturnType<typeof takeOfferAmounts>>;
  catPresence: CatPresence;
}) {
  const { paying, receiving, passThrough, makerRoyalties, takerRoyalties } =
    amounts;
  return (
    <div className='space-y-3 rounded-lg border p-3 text-sm'>
      <p className='text-xs text-muted-foreground'>
        <Trans>
          These amounts include any royalties you pay. Your network fee is
          separate.
        </Trans>
      </p>
      {paying.length > 0 && (
        <>
          <h3 className='font-medium'>
            <Trans>You pay</Trans>
          </h3>
          <Assets exactAmounts assets={paying} catPresence={catPresence} />
        </>
      )}
      {receiving.length > 0 && (
        <>
          <h3 className='font-medium'>
            <Trans>You receive</Trans>
          </h3>
          <Assets exactAmounts assets={receiving} catPresence={catPresence} />
        </>
      )}
      {!paying.length && !receiving.length && (
        <Trans>No net change before the network fee.</Trans>
      )}
      {passThrough.length > 0 && (
        <div className='space-y-2'>
          <h3 className='font-medium'>
            <Trans>Pass-through NFTs</Trans>
          </h3>
          <p className='text-xs text-muted-foreground'>
            <Trans>
              These NFTs go directly between the other participants. You neither
              send nor receive them.
            </Trans>
          </p>
          <Assets exactAmounts assets={passThrough} catPresence={catPresence} />
        </div>
      )}
      {(makerRoyalties.length > 0 || takerRoyalties.length > 0) && (
        <details className='space-y-2'>
          <summary className='cursor-pointer'>
            <Trans>Royalty breakdown</Trans>
          </summary>
          {takerRoyalties.length > 0 && (
            <>
              <Trans>Paid by you, already included above</Trans>
              <Assets
                exactAmounts
                assets={takerRoyalties}
                catPresence={catPresence}
              />
            </>
          )}
          {makerRoyalties.length > 0 && (
            <>
              <Trans>Paid by the maker to the creator</Trans>
              <Assets
                exactAmounts
                assets={makerRoyalties}
                catPresence={catPresence}
              />
            </>
          )}
        </details>
      )}
    </div>
  );
}
