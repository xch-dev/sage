import Container from '@/components/Container';
import { ImportSpendBundleDialog } from '@/components/dialogs/ImportSpendBundleDialog';
import Header from '@/components/Header';
import { Pagination } from '@/components/Pagination';
import { ReceiveAddress } from '@/components/ReceiveAddress';
import { TransactionListView } from '@/components/TransactionListView';
import { TransactionOptions } from '@/components/TransactionOptions';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { CustomError } from '@/contexts/ErrorContext';
import { useErrors } from '@/hooks/useErrors';
import { useIntersectionObserver } from '@/hooks/useIntersectionObserver';
import { useTransactionsParams } from '@/hooks/useTransactionsParams';
import {
  exportTransactions,
  queryTransactions,
} from '@/lib/exportTransactions';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Info } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  commands,
  events,
  PendingTransactionRecord,
  TransactionRecord,
} from '../bindings';

export function Transactions() {
  const { addError } = useErrors();
  const [params, setParams] = useTransactionsParams();
  const { page, pageSize, search, ascending, summarized } = params;
  const query = useMemo(
    () => ({ search, ascending, page, pageSize }),
    [search, ascending, page, pageSize],
  );
  const [result, setResult] = useState<{
    query: typeof query;
    history: {
      transactions: TransactionRecord[];
      pending: PendingTransactionRecord[];
      total: number;
    } | null;
  } | null>(null);
  const isLoading = result?.query !== query;
  const history = isLoading ? null : result.history;
  const loadFailed = !isLoading && !history;
  // The page selector stays mounted when paging within the same filter.
  const totalTransactions =
    result?.query.search === search ? (result.history?.total ?? 0) : 0;
  const optionsRef = useRef<HTMLDivElement>(null);
  const [isOptionsVisible, setIsOptionsVisible] = useState(true);
  const listRef = useRef<HTMLDivElement>(null);
  const [isImportOpen, setIsImportOpen] = useState(false);

  useIntersectionObserver(optionsRef, ([entry]) => {
    setIsOptionsVisible(entry.isIntersecting);
  });

  const refreshTransactions = useRef<() => void>(undefined);
  useEffect(() => {
    let active = true;
    let loading = false;
    let refreshQueued = false;

    // Each search owns its results. Sync events during a slow lookup
    // request one follow-up refresh without discarding the first result.
    const refresh = async () => {
      if (!active) return;
      if (loading) {
        refreshQueued = true;
        return;
      }
      loading = true;
      try {
        const [confirmed, pendingResult] = await Promise.all([
          queryTransactions(query),
          // Only confirmed transactions support filtering and export.
          query.search ? null : commands.getPendingTransactions({}),
        ]);
        if (!active) return;
        setResult({
          query,
          history: { ...confirmed, pending: pendingResult?.transactions ?? [] },
        });
      } catch (error: unknown) {
        if (!active) return;
        // A failed refresh may retain valid results only for this exact query.
        setResult((previous) =>
          previous?.query === query ? previous : { query, history: null },
        );
        addError(error as CustomError);
      } finally {
        loading = false;
        if (active && refreshQueued) {
          refreshQueued = false;
          void refresh();
        }
      }
    };

    refreshTransactions.current = refresh;
    void refresh();

    const unlisten = events.syncEvent.listen((data) => {
      switch (data.payload.type) {
        case 'coin_state':
        case 'cat_info':
        case 'did_info':
        case 'nft_data':
        case 'puzzle_batch_synced':
        case 'transaction_failed':
          void refresh();
      }
    });

    return () => {
      active = false;
      unlisten.then((u) => u());
    };
  }, [query, addError]);

  const handlePageChange = useCallback(
    (newPage: number, compact?: boolean) => {
      setParams({ page: newPage });
      if (compact) {
        listRef.current?.scrollIntoView({
          behavior: 'smooth',
          block: 'start',
        });
      }
    },
    [setParams],
  );

  const handlePageSizeChange = useCallback(
    (newSize: number, compact?: boolean) => {
      setParams({ pageSize: newSize, page: 1 });
      if (compact) {
        listRef.current?.scrollIntoView({
          behavior: 'smooth',
          block: 'start',
        });
      }
    },
    [setParams],
  );

  const renderPagination = useCallback(
    (compact = false) => (
      <Pagination
        page={page}
        total={totalTransactions}
        pageSize={pageSize}
        onPageChange={(newPage) => handlePageChange(newPage, compact)}
        onPageSizeChange={(newSize) => handlePageSizeChange(newSize, compact)}
        pageSizeOptions={[10, 25, 50, 100, 250, 500]}
        compact={compact}
        isLoading={isLoading}
      />
    ),
    [
      page,
      pageSize,
      totalTransactions,
      isLoading,
      handlePageChange,
      handlePageSizeChange,
    ],
  );

  return (
    <>
      <Header
        title={t`Transactions`}
        paginationControls={
          !isOptionsVisible ? renderPagination(true) : undefined
        }
      >
        <ReceiveAddress />
      </Header>
      <Container>
        {!search &&
          history?.transactions.length === 0 &&
          history.pending.length === 0 && (
            <Alert className='mb-4'>
              <Info className='h-4 w-4' aria-hidden='true' />
              <AlertTitle>
                <Trans>Note</Trans>
              </AlertTitle>
              <AlertDescription>
                <Trans>You have not made any transactions yet.</Trans>
              </AlertDescription>
            </Alert>
          )}

        <div ref={optionsRef}>
          <TransactionOptions
            params={params}
            onParamsChange={setParams}
            className='mb-4'
            renderPagination={() => renderPagination(false)}
            onExport={
              history
                ? () => exportTransactions({ search, ascending })
                : undefined
            }
            onImportSpendBundle={() => setIsImportOpen(true)}
          />
        </div>

        {search && history && (
          <p className='mb-3 text-sm text-muted-foreground' role='status'>
            <Trans>
              Amounts reflect matching confirmed coins, including change. Clear
              the search to see pending transactions.
            </Trans>
          </p>
        )}

        <div ref={listRef}>
          {loadFailed ? (
            <Alert
              variant='destructive'
              className='flex items-center justify-between'
            >
              <AlertDescription>
                <Trans>Could not load transactions.</Trans>
              </AlertDescription>
              <Button
                size='sm'
                variant='outline'
                onClick={() => {
                  setResult(null);
                  refreshTransactions.current?.();
                }}
              >
                <Trans>Retry</Trans>
              </Button>
            </Alert>
          ) : (
            <TransactionListView
              transactions={history?.transactions ?? []}
              pendingTransactions={history?.pending ?? []}
              onSortingChange={(value) => {
                setParams({ ascending: value, page: 1 });
              }}
              isLoading={isLoading}
              summarized={summarized}
            />
          )}
        </div>
      </Container>

      <ImportSpendBundleDialog
        open={isImportOpen}
        setOpen={setIsImportOpen}
        onSubmitted={() => refreshTransactions.current?.()}
      />
    </>
  );
}
