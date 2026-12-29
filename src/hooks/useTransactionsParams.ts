import { useEffect, useRef } from 'react';
import { useLocation, useSearchParams } from 'react-router-dom';
import { useLocalStorage } from 'usehooks-ts';

export const TRANSACTION_PAGE_SIZE_STORAGE_KEY =
  'sage-wallet-transaction-page-size';
export const TRANSACTION_SORT_MODE_STORAGE_KEY =
  'sage-wallet-transaction-sort-mode';
export const TRANSACTION_VIEW_MODE_STORAGE_KEY =
  'sage-wallet-transaction-view-mode';

export interface TransactionParams {
  page: number;
  pageSize: number;
  search: string;
  ascending: boolean;
  summarized: boolean;
}

export type SetTransactionParams = (params: Partial<TransactionParams>) => void;

export function useTransactionsParams(): [
  TransactionParams,
  SetTransactionParams,
] {
  const [params, setParams] = useSearchParams();

  const [storedSortMode, setStoredSortMode] = useLocalStorage<boolean>(
    TRANSACTION_SORT_MODE_STORAGE_KEY,
    false,
  );

  const [storedPageSize, setStoredPageSize] = useLocalStorage<number>(
    TRANSACTION_PAGE_SIZE_STORAGE_KEY,
    10,
  );

  const [storedViewMode, setStoredViewMode] = useLocalStorage<boolean>(
    TRANSACTION_VIEW_MODE_STORAGE_KEY,
    true, // Default to summarized view
  );

  const page = parseInt(params.get('page') ?? '1');
  const rawSearch = params.get('search');
  const search = rawSearch?.trim() ? rawSearch : '';
  const ascending = params.get('ascending')
    ? params.get('ascending') === 'true'
    : storedSortMode;
  const pageSize = parseInt(
    params.get('pageSize') ?? storedPageSize.toString(),
  );
  const summarized = params.get('summarized')
    ? params.get('summarized') === 'true'
    : storedViewMode;

  // React Router builds each update from the last rendered URL. If another
  // control changes while a search is navigating, keep the submitted filter
  // and reset to its first page instead of paging through the old results.
  const { key } = useLocation();
  const pendingSearch = useRef<string | null>(null);
  useEffect(() => {
    // A sidebar or history navigation can supersede the submitted search.
    pendingSearch.current = null;
  }, [key]);

  const updateParams = ({
    page,
    pageSize,
    search,
    ascending,
    summarized,
  }: Partial<TransactionParams>) => {
    if (search !== undefined) pendingSearch.current = search;
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        const filter = pendingSearch.current;
        if (filter !== null && filter !== (prev.get('search') ?? '')) {
          next.set('page', '1');
          if (filter) next.set('search', filter);
          else next.delete('search');
        } else if (page !== undefined) {
          next.set('page', page.toString());
        }

        if (pageSize !== undefined) {
          next.set('pageSize', pageSize.toString());
          setStoredPageSize(pageSize);
        }

        if (ascending !== undefined) {
          next.set('ascending', ascending.toString());
          setStoredSortMode(ascending);
        }

        if (summarized !== undefined) {
          next.set('summarized', summarized.toString());
          setStoredViewMode(summarized);
        }

        return next;
      },
      { replace: true },
    );
  };

  return [
    {
      page,
      pageSize,
      search,
      ascending,
      summarized,
    },
    updateParams,
  ];
}
