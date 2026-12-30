import type { NftUpdaterKind, OfferSummary } from '@/bindings';
import { t } from '@lingui/core/macro';

/**
 * Whether the owner of an NFT may be able to change its metadata beyond appending URIs.
 * Unknown updaters are treated as mutable, since nothing is known about how they behave.
 */
export function isMutableNft(kind: NftUpdaterKind | null | undefined): boolean {
  return kind === 'any' || kind === 'unknown';
}

export function mutableNftExplanation(kind: NftUpdaterKind): string {
  return kind === 'unknown'
    ? t`This NFT uses an unrecognized metadata updater, so its owner may be able to change or replace its metadata, including its name and image.`
    : t`The owner of this NFT can change or replace all of its metadata, including its name and image, at any time.`;
}

/**
 * Labels a mutable NFT in a warning. Its name can be changed by the owner, so the NFT ID
 * is always included, since that's what identifies it.
 */
export function mutableNftLabel(name: string | null, nftId: string): string {
  const shortId = `${nftId.slice(0, 10)}...${nftId.slice(-4)}`;
  return name ? `${name} (${shortId})` : shortId;
}

/** An NFT may appear on both sides. Only its full ID identifies it. */
export function mutableOfferNftLabels({
  taker,
  maker,
}: OfferSummary): string[] {
  const seen = new Set<string>();
  const labels: string[] = [];
  for (const { asset, nft_metadata_updater_kind } of [...taker, ...maker]) {
    if (!isMutableNft(nft_metadata_updater_kind)) continue;
    const id = asset.asset_id;
    if (!id) {
      labels.push(asset.name ?? t`Unknown NFT`);
    } else if (!seen.has(id)) {
      seen.add(id);
      labels.push(mutableNftLabel(asset.name, id));
    }
  }
  return labels;
}
