import {
  OfferFindSide,
  OfferKind,
  OfferRecordStatus,
  OfferSortMode,
} from '@/bindings';
import { CardSize } from '@/hooks/useNftParams';
import { useCallback, useMemo } from 'react';
import { useSearchParams } from 'react-router-dom';
import { useLocalStorage } from 'usehooks-ts';

export const OFFER_STATUS_STORAGE_KEY = 'sage-offer-filter';
export const OFFER_KIND_STORAGE_KEY = 'sage-offer-kind';
export const OFFER_SIDE_STORAGE_KEY = 'sage-offer-find-side';
export const OFFER_SORT_STORAGE_KEY = 'sage-offer-sort';
export const OFFER_ASCENDING_STORAGE_KEY = 'sage-offer-ascending';
export const OFFER_PAGE_SIZE_STORAGE_KEY = 'sage-offer-page-size';
export const OFFER_CARD_SIZE_STORAGE_KEY = 'sage-offer-card-size';

export type OfferStatusFilter = OfferRecordStatus | 'all';
export type OfferKindFilter = OfferKind | 'all';

export interface OfferParams {
  page: number;
  pageSize: number;
  query: string | null;
  status: OfferStatusFilter;
  kind: OfferKindFilter;
  findSide: OfferFindSide;
  sort: OfferSortMode;
  ascending: boolean;
  cardSize: CardSize;
}

/** The params that affect which offers are fetched (display settings excluded). */
export type OfferQueryParams = Omit<OfferParams, 'cardSize'>;

export type SetOfferParams = (params: Partial<OfferParams>) => void;

export function useOfferParams(): [OfferParams, SetOfferParams] {
  const [searchParams, setSearchParams] = useSearchParams();
  const [status, setStatus] = useLocalStorage<OfferStatusFilter>(
    OFFER_STATUS_STORAGE_KEY,
    'all',
  );
  const [kind, setKind] = useLocalStorage<OfferKindFilter>(
    OFFER_KIND_STORAGE_KEY,
    'all',
  );
  const [findSide, setFindSide] = useLocalStorage<OfferFindSide>(
    OFFER_SIDE_STORAGE_KEY,
    'any',
  );
  const [sort, setSort] = useLocalStorage<OfferSortMode>(
    OFFER_SORT_STORAGE_KEY,
    'created',
  );
  const [ascending, setAscending] = useLocalStorage<boolean>(
    OFFER_ASCENDING_STORAGE_KEY,
    false,
  );
  const [pageSize, setPageSize] = useLocalStorage<number>(
    OFFER_PAGE_SIZE_STORAGE_KEY,
    24,
  );
  const [cardSize, setCardSize] = useLocalStorage<CardSize>(
    OFFER_CARD_SIZE_STORAGE_KEY,
    CardSize.Large,
  );

  const params = useMemo(() => {
    const pageParam = searchParams.get('page');
    const pageNumber = pageParam ? Number(pageParam) : 1;
    const page =
      Number.isInteger(pageNumber) && pageNumber > 0 ? pageNumber : 1;

    const queryParam = searchParams.get('query');
    const query = queryParam && queryParam.trim() !== '' ? queryParam : null;

    return {
      page,
      pageSize,
      query,
      status,
      kind,
      findSide,
      sort,
      ascending,
      cardSize,
    };
  }, [
    searchParams,
    pageSize,
    status,
    kind,
    findSide,
    sort,
    ascending,
    cardSize,
  ]);

  const setParams = useCallback(
    (newParams: Partial<OfferParams>) => {
      if (newParams.status !== undefined) setStatus(newParams.status);
      if (newParams.kind !== undefined) setKind(newParams.kind);
      if (newParams.findSide !== undefined) setFindSide(newParams.findSide);
      if (newParams.sort !== undefined) setSort(newParams.sort);
      if (newParams.ascending !== undefined) setAscending(newParams.ascending);
      if (newParams.pageSize !== undefined) setPageSize(newParams.pageSize);
      if (newParams.cardSize !== undefined) setCardSize(newParams.cardSize);

      if (newParams.page === undefined && newParams.query === undefined) {
        return;
      }

      // Update from the latest URL rather than a captured `params`, so
      // back-to-back calls don't drop each other and unrelated params survive.
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);

          if (newParams.page !== undefined) {
            if (newParams.page > 1) next.set('page', newParams.page.toString());
            else next.delete('page');
          }

          if (newParams.query !== undefined) {
            if (newParams.query) next.set('query', newParams.query);
            else next.delete('query');
          }

          return next;
        },
        { replace: true },
      );
    },
    [
      setSearchParams,
      setStatus,
      setKind,
      setFindSide,
      setSort,
      setAscending,
      setPageSize,
      setCardSize,
    ],
  );

  return [params, setParams];
}
