import { DebouncedSearchInput } from '@/components/DebouncedSearchInput';
import {
  SetTransactionParams,
  TransactionParams,
} from '@/hooks/useTransactionsParams';
import { t } from '@lingui/core/macro';
import { AnimatePresence, motion } from 'framer-motion';
import {
  ArrowDownAz,
  ArrowUpAz,
  Download,
  FileInput,
  List,
  ListFilter,
  Settings2,
} from 'lucide-react';
import { useState } from 'react';
import { Button } from './ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from './ui/dropdown-menu';

const optionsPaginationVariants = {
  enter: { opacity: 1, y: 0 },
  exit: { opacity: 0, y: 20, transition: { duration: 0.15 } },
};

interface TransactionOptionsProps {
  params: TransactionParams;
  onParamsChange: SetTransactionParams;
  className?: string;
  renderPagination: () => React.ReactNode;
  onExport?: () => void;
  onImportSpendBundle?: () => void;
}

export function TransactionOptions({
  params,
  onParamsChange,
  className,
  renderPagination,
  onExport,
  onImportSpendBundle,
}: TransactionOptionsProps) {
  const { search, ascending, summarized } = params;
  const [searchPending, setSearchPending] = useState(false);

  return (
    <div
      className={`flex flex-col gap-4 ${className}`}
      role='toolbar'
      aria-label={t`Transaction filtering and sorting options`}
    >
      <DebouncedSearchInput
        value={search || null}
        onPendingChange={setSearchPending}
        onChange={(value) => onParamsChange({ search: value ?? '', page: 1 })}
        placeholder={t`Search transactions...`}
      />

      <div className='flex items-center justify-between'>
        <AnimatePresence mode='wait'>
          <motion.div
            key='pagination'
            initial={{ opacity: 0, y: 20 }}
            animate={optionsPaginationVariants.enter}
            exit={optionsPaginationVariants.exit}
          >
            {renderPagination()}
          </motion.div>
        </AnimatePresence>
        <div className='flex gap-2'>
          <Button
            variant='outline'
            size='icon'
            aria-label={t`Export transactions`}
            title={t`Export transactions`}
            disabled={searchPending || !onExport}
            onClick={onExport}
          >
            <Download className='h-4 w-4' aria-hidden='true' />
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant='outline'
                size='icon'
                aria-label={t`View options`}
                title={t`View options`}
              >
                <Settings2 className='h-4 w-4' aria-hidden='true' />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align='end'>
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={() => onParamsChange({ ascending: !ascending })}
              >
                {ascending ? (
                  <ArrowDownAz className='mr-2 h-4 w-4' aria-hidden='true' />
                ) : (
                  <ArrowUpAz className='mr-2 h-4 w-4' aria-hidden='true' />
                )}
                {ascending ? t`Sort Descending` : t`Sort Ascending`}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                className='cursor-pointer'
                onClick={() => onParamsChange({ summarized: !summarized })}
              >
                {summarized ? (
                  <ListFilter className='mr-2 h-4 w-4' aria-hidden='true' />
                ) : (
                  <List className='mr-2 h-4 w-4' aria-hidden='true' />
                )}
                {summarized ? t`Detailed View` : t`Summarized View`}
              </DropdownMenuItem>
              {onImportSpendBundle && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    className='cursor-pointer'
                    onClick={onImportSpendBundle}
                  >
                    <FileInput className='mr-2 h-4 w-4' aria-hidden='true' />
                    {t`Import Spend Bundle`}
                  </DropdownMenuItem>
                </>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>
    </div>
  );
}
