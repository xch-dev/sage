import Container from '@/components/Container';
import { ImportSpendBundleDialog } from '@/components/dialogs/ImportSpendBundleDialog';
import Header from '@/components/Header';
import { Loading } from '@/components/Loading';
import { Pagination } from '@/components/Pagination';
import { ReceiveAddress } from '@/components/ReceiveAddress';
import { TransactionListView } from '@/components/TransactionListView';
import { TransactionOptions } from '@/components/TransactionOptions';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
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
import { AnimatePresence, motion } from 'framer-motion';
import { Info } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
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
  const [transactions, setTransactions] = useState<TransactionRecord[]>([]);
  const [pendingTransactions, setPendingTransactions] = useState<
    PendingTransactionRecord[]
  >([]);
  const [totalTransactions, setTotalTransactions] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const optionsRef = useRef<HTMLDivElement>(null);
  const [isOptionsVisible, setIsOptionsVisible] = useState(true);
  const listRef = useRef<HTMLDivElement>(null);
  const [isPaginationLoading, setIsPaginationLoading] = useState(false);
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
        const [result, pendingResult] = await Promise.all([
          queryTransactions({ search, ascending, page, pageSize }),
          // Only confirmed transactions support filtering and export.
          search ? null : commands.getPendingTransactions({}),
        ]);
        if (!active) return;
        setTransactions(result.transactions);
        setTotalTransactions(result.total);
        setPendingTransactions(pendingResult?.transactions ?? []);
      } catch (error: unknown) {
        if (active) addError(error as CustomError);
      } finally {
        loading = false;
        if (active) {
          setIsLoading(false);
          setIsPaginationLoading(false);
          if (refreshQueued) {
            refreshQueued = false;
            void refresh();
          }
        }
      }
    };

    refreshTransactions.current = refresh;
    setIsLoading(true);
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
  }, [search, page, pageSize, ascending, addError]);

  // Add a new useEffect to handle summarized view toggle
  useEffect(() => {
    // This effect only handles the loading state for summarized view toggle
    // It doesn't need to fetch new data, just update the UI state
    if (isPaginationLoading && !isLoading) {
      // If we're in pagination loading state but not in the main loading state,
      // it might be due to a summarized view toggle, so clear the loading state
      setIsPaginationLoading(false);
    }
  }, [summarized, isPaginationLoading, isLoading]);

  const handlePageChange = useCallback(
    (newPage: number, compact?: boolean) => {
      setIsPaginationLoading(true);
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
      setIsPaginationLoading(true);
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
        isLoading={isLoading || isPaginationLoading}
      />
    ),
    [
      page,
      pageSize,
      totalTransactions,
      isLoading,
      isPaginationLoading,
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
          transactions.length === 0 &&
          pendingTransactions.length === 0 &&
          !isLoading &&
          !isPaginationLoading && (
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
            onParamsChange={(newParams) => {
              if (
                newParams.page !== params.page ||
                newParams.pageSize !== params.pageSize ||
                newParams.summarized !== params.summarized
              ) {
                setIsPaginationLoading(true);
              }
              setParams(newParams);
            }}
            className='mb-4'
            renderPagination={() => renderPagination(false)}
            onExport={() =>
              exportTransactions({
                search,
                ascending,
              })
            }
            onImportSpendBundle={() => setIsImportOpen(true)}
          />
        </div>

        {search && (
          <p className='mb-3 text-sm text-muted-foreground' role='status'>
            <Trans>
              Amounts reflect matching confirmed coins, including change. Clear
              the search to see pending transactions.
            </Trans>
          </p>
        )}

        <div ref={listRef} className='relative'>
          <AnimatePresence>
            {isPaginationLoading && (
              <motion.div
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                className='absolute inset-0 flex items-center justify-center bg-background/80 backdrop-blur-xs z-10 rounded-md'
                style={{ minHeight: '200px' }}
              >
                <Loading size={40} text={t`Loading transactions...`} />
              </motion.div>
            )}
          </AnimatePresence>

          <TransactionListView
            transactions={transactions}
            pendingTransactions={pendingTransactions}
            onSortingChange={(value) => {
              setIsPaginationLoading(true);
              setParams({ ascending: value, page: 1 });
            }}
            isLoading={isLoading && !isPaginationLoading}
            summarized={summarized}
          />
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
