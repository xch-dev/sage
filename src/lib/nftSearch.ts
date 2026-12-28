import { isValidAddress } from '@/lib/utils';

export function nftSearch(query: string | null) {
  return query && isValidAddress(query, 'nft')
    ? { nft_id: query, name: null }
    : { name: query || null };
}
