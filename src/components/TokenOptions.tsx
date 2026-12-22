import { t } from '@lingui/core/macro';
import {
  ArrowDownAz,
  ArrowUpAz,
  EyeOff,
  SearchIcon,
  LayoutGrid,
  List,
  MoreVertical,
  XIcon,
  Filter,
  FilterX,
  Eye,
  Download,
} from 'lucide-react';
import { Button } from './ui/button';
import { Input } from './ui/input';
import { ViewMode } from './ViewToggle';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from './ui/dropdown-menu';
import { TokenSortMode } from '@/hooks/useTokenParams';
import { useDebounce } from '@/hooks/useDebounce';
import { usePrices } from '@/hooks/usePrices';
import { useEffect, useRef, useState } from 'react';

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
  const [searchValue, setSearchValue] = useState(query);
  const debouncedSearch = useDebounce(searchValue);

  useEffect(() => {
    setSearchValue(query);
  }, [query]);

  useEffect(() => {
    if (debouncedSearch !== query) {
      setQuery(debouncedSearch);
    }
  }, [debouncedSearch, query, setQuery]);

  // Stays open while there's something to search for, such as after coming back to this page.
  const [isOpen, setIsOpen] = useState(false);
  const isSearching = isOpen || searchValue !== '';
  const searchRef = useRef<HTMLInputElement>(null);
  const focusSearch = useRef(false);

  useEffect(() => {
    if (!isSearching || !focusSearch.current) return;
    focusSearch.current = false;
    searchRef.current?.focus();
  }, [isSearching]);

  const closeSearch = () => {
    setSearchValue('');
    setIsOpen(false);
  };

  return (
    <div className='flex min-w-0 flex-1 items-center justify-end gap-1'>
      {isSearching && (
        <div className='relative max-w-64 min-w-0 flex-1' role='search'>
          <Input
            ref={searchRef}
            value={searchValue}
            aria-label={t`Search tokens...`}
            placeholder={t`Search tokens...`}
            onChange={(e) => setSearchValue(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') closeSearch();
            }}
            className='w-full pr-9'
          />
          <Button
            variant='ghost'
            size='icon'
            title={t`Clear search`}
            aria-label={t`Clear search`}
            className='absolute right-0 top-0 hover:bg-transparent'
            onClick={closeSearch}
          >
            <XIcon className='h-4 w-4' aria-hidden='true' />
          </Button>
        </div>
      )}
      {!isSearching && (
        <Button
          variant='ghost'
          size='icon'
          aria-label={t`Search tokens`}
          title={t`Search tokens`}
          onClick={() => {
            setIsOpen(true);
            focusSearch.current = true;
          }}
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
