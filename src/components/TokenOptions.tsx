import { t } from '@lingui/core/macro';
import {
  ArrowDownAz,
  ArrowUpAz,
  EyeOff,
  SearchIcon,
  LayoutGrid,
  List,
  MoreVertical,
  Filter,
  FilterX,
  Eye,
  Download,
} from 'lucide-react';
import { Button } from './ui/button';
import { DebouncedSearchInput } from './DebouncedSearchInput';
import { ViewMode } from './ViewToggle';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from './ui/dropdown-menu';
import { TokenSortMode } from '@/hooks/useTokenParams';
import { usePrices } from '@/hooks/usePrices';
import { useState } from 'react';

interface TokenOptionsProps {
  query: string;
  setQuery: (query: string) => void;
  viewMode: ViewMode;
  setViewMode: (view: ViewMode) => void;
  sortMode: TokenSortMode;
  setSortMode: (mode: TokenSortMode) => void;
  showZeroBalanceTokens: boolean;
  setShowZeroBalanceTokens: (show: boolean) => void;
  showHiddenCats: boolean;
  setShowHiddenCats: (show: boolean) => void;
  onExport?: () => void;
}

export function TokenOptions({
  query,
  setQuery,
  viewMode,
  setViewMode,
  sortMode,
  setSortMode,
  showZeroBalanceTokens: showZeroBalances,
  setShowZeroBalanceTokens: setShowZeroBalances,
  showHiddenCats,
  setShowHiddenCats,
  onExport,
}: TokenOptionsProps) {
  const { fiatCurrency } = usePrices();
  // Stays open while there's something to search for, such as after coming back to this page.
  const [search, setSearch] = useState<'open' | 'closed' | null>(null);

  return (
    <div className='flex min-w-0 flex-1 items-center justify-end gap-1'>
      {search === 'open' || query ? (
        <DebouncedSearchInput
          value={query}
          onChange={(value) => {
            setQuery(value ?? '');
            setSearch('open');
          }}
          placeholder={t`Search tokens...`}
          className='max-w-64 min-w-0'
          autoFocus={search === 'open'}
          onClose={() => setSearch('closed')}
        />
      ) : (
        <Button
          variant='ghost'
          size='icon'
          aria-label={t`Search tokens`}
          title={t`Search tokens`}
          autoFocus={search === 'closed'}
          onClick={() => setSearch('open')}
        >
          <SearchIcon className='h-4 w-4' aria-hidden='true' />
        </Button>
      )}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            variant='ghost'
            size='icon'
            className='-mr-2 shrink-0'
            aria-label={t`View options`}
            title={t`View options`}
          >
            <MoreVertical className='h-4 w-4' aria-hidden='true' />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align='end'>
          <DropdownMenuItem
            className='cursor-pointer'
            onClick={() => setViewMode(viewMode === 'grid' ? 'list' : 'grid')}
          >
            {viewMode === 'grid' ? (
              <List className='mr-2 h-4 w-4' aria-hidden='true' />
            ) : (
              <LayoutGrid className='mr-2 h-4 w-4' aria-hidden='true' />
            )}
            {viewMode === 'grid'
              ? t`Switch to list view`
              : t`Switch to grid view`}
          </DropdownMenuItem>
          <DropdownMenuItem
            className='cursor-pointer'
            onClick={() => setShowZeroBalances(!showZeroBalances)}
          >
            {showZeroBalances ? (
              <Filter className='mr-2 h-4 w-4' aria-hidden='true' />
            ) : (
              <FilterX className='mr-2 h-4 w-4' aria-hidden='true' />
            )}
            {showZeroBalances
              ? t`Hide Zero Balance Tokens`
              : t`Show Zero Balance Tokens`}
          </DropdownMenuItem>

          <DropdownMenuItem
            className='cursor-pointer'
            onClick={() => setShowHiddenCats(!showHiddenCats)}
          >
            {showHiddenCats ? (
              <EyeOff className='mr-2 h-4 w-4' aria-hidden='true' />
            ) : (
              <Eye className='mr-2 h-4 w-4' aria-hidden='true' />
            )}
            {showHiddenCats
              ? t`Conceal Hidden Tokens`
              : t`Reveal Hidden Tokens`}
          </DropdownMenuItem>
          <DropdownMenuItem
            className='cursor-pointer'
            onClick={() =>
              setSortMode(
                sortMode === TokenSortMode.Name
                  ? TokenSortMode.Balance
                  : TokenSortMode.Name,
              )
            }
          >
            {sortMode === TokenSortMode.Name ? (
              <ArrowDownAz className='mr-2 h-4 w-4' aria-hidden='true' />
            ) : (
              <ArrowUpAz className='mr-2 h-4 w-4' aria-hidden='true' />
            )}
            {sortMode === TokenSortMode.Name
              ? fiatCurrency
                ? t`Sort by Balance (${fiatCurrency})`
                : t`Sort by Balance`
              : t`Sort by Name`}
          </DropdownMenuItem>
          <DropdownMenuItem className='cursor-pointer' onClick={onExport}>
            <Download className='mr-2 h-4 w-4' aria-hidden='true' />
            {t`Export tokens`}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}
