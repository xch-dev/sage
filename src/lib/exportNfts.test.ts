import { commands, type NftRecord } from '@/bindings';
import { NftGroupMode, NftSortMode } from '@/hooks/useNftParams';
import { bech32m } from 'bech32';
import { expect, it, vi } from 'vitest';
import { queryNfts } from './exportNfts';

vi.mock('@/bindings', () => ({ commands: { getNfts: vi.fn() } }));
vi.mock('./exportText', () => ({ exportText: vi.fn() }));

const params = {
  sort: NftSortMode.Recent,
  group: NftGroupMode.OwnerDid,
  showHidden: true,
  ownerDid: 'No did',
  query: bech32m.encode('nft', bech32m.toWords(new Uint8Array(32).fill(8))),
};

it('uses the owned coin and active gallery filters for exact ID searches and exports', async () => {
  const current = {
    launcher_id: params.query,
    coin_id: 'ab'.repeat(32),
  } as NftRecord;
  vi.mocked(commands.getNfts)
    .mockResolvedValueOnce({ nfts: [], total: 0 })
    .mockResolvedValueOnce({ nfts: [current], total: 1 });

  expect(await queryNfts(params, 12, 0)).toEqual({ nfts: [], total: 0 });
  expect(commands.getNfts).toHaveBeenCalledWith({
    nft_id: params.query,
    name: null,
    owner_did_id: 'none',
    minter_did_id: null,
    collection_id: null,
    include_hidden: true,
    sort_mode: 'recent',
    offset: 0,
    limit: 12,
  });
  expect(await queryNfts(params, 1000000, 0)).toEqual({
    nfts: [current],
    total: 1,
  });
});
