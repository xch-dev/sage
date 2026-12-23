import Container from '@/components/Container';
import Header from '@/components/Header';
import { NumberFormat } from '@/components/NumberFormat';
import { ReceiveDialog } from '@/components/dialogs/ReceiveDialog';
import { Panel } from '@/components/PageLayout';
import { RecentActivity } from '@/components/RecentActivity';
import { WalletKindBadge } from '@/components/WalletKindBadge';
import { Button } from '@/components/ui/button';
import { TokenGridView } from '@/components/TokenGridView';
import { TokenListView } from '@/components/TokenListView';
import { TokenOptions } from '@/components/TokenOptions';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { ReadOnlyButton } from '@/components/ReadOnlyButton';
import { VaultNotices } from '@/components/vaults/VaultNotices';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { usePrices } from '@/hooks/usePrices';
import { TokenSortMode, useTokenParams } from '@/hooks/useTokenParams';
import { offersEnabled } from '@/lib/features';
import { exportTokens } from '@/lib/exportTokens';
import { fromMojos, isValidAssetId, toDecimal } from '@/lib/utils';
import { PricedTokenRecord } from '@/types/TokenViewProps';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import {
  ArrowDownLeft,
  ArrowUpRight,
  Coins,
  Handshake,
  InfoIcon,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { toast } from 'react-toastify';
import { commands, events, TokenRecord } from '../bindings';
import { useWalletState } from '../state';

export function TokenList() {
  const { isReadOnly, isWatchOnly, isVault, isTransactionDisabled } =
    useWallet();
  const navigate = useNavigate();
  const walletState = useWalletState();
  const { getBalanceInFiat, getPriceInFiat, fiatCurrency } = usePrices();
  const { addError } = useErrors();
  const [params, setParams] = useTokenParams();
  const { viewMode, sortMode, showZeroBalanceTokens, showHiddenCats } = params;
  const [tokens, setTokens] = useState<TokenRecord[]>([]);
  const [isReceiveOpen, setIsReceiveOpen] = useState(false);

  const pricedTokens = useMemo(
    () =>
      tokens.map((token): PricedTokenRecord => {
        const balance = Number(toDecimal(token.balance, token.precision));
        const fiatValue = parseFloat(
          getBalanceInFiat(token.asset_id, balance.toString()),
        );

        return {
          ...token,
          balanceInFiat: fiatValue,
          priceInFiat: getPriceInFiat(token.asset_id),
        };
      }),
    [tokens, getBalanceInFiat, getPriceInFiat],
  );

  const shownTokens = [...pricedTokens]
    .sort((a, b) => {
      if (!a.asset_id && b.asset_id) return -1;
      if (a.asset_id && !b.asset_id) return 1;

      if (a.visible && !b.visible) return -1;
      if (!a.visible && b.visible) return 1;

      if (sortMode === TokenSortMode.Balance) {
        if (a.balanceInFiat !== b.balanceInFiat) {
          return b.balanceInFiat - a.balanceInFiat;
        }
        return (
          Number(toDecimal(b.balance, 3)) - Number(toDecimal(a.balance, 3))
        );
      }

      const aName = a.name || 'Unknown CAT';
      const bName = b.name || 'Unknown CAT';

      if (aName === 'Unknown CAT' && bName !== 'Unknown CAT') return 1;
      if (bName === 'Unknown CAT' && aName !== 'Unknown CAT') return -1;

      return aName.localeCompare(bName);
    })
    .filter((token) => {
      if (!token.asset_id) return true;

      if (!showHiddenCats && !token.visible) {
        return false;
      }

      if (!showZeroBalanceTokens && Number(toDecimal(token.balance, 3)) === 0) {
        return false;
      }

      if (params.search) {
        if (isValidAssetId(params.search)) {
          return token.asset_id?.toLowerCase() === params.search.toLowerCase();
        }

        const searchTerm = params.search.toLowerCase();
        const name = (token.name || 'Unknown CAT').toLowerCase();
        const ticker = (token.ticker || '').toLowerCase();
        return name.includes(searchTerm) || ticker.includes(searchTerm);
      }

      return true;
    });

  // Every token that isn't hidden, whether or not it's in the list below.
  const totalInFiat = pricedTokens
    .filter((token) => token.asset_id === null || token.visible)
    .reduce((total, token) => total + (token.balanceInFiat || 0), 0);

  const updateCats = useCallback(
    () =>
      Promise.all([commands.getToken({ asset_id: null }), commands.getCats({})])
        .then(([xch, data]) =>
          setTokens([...(xch.token ? [xch.token] : []), ...data.cats]),
        )
        .catch(addError),
    [addError],
  );

  useEffect(() => {
    updateCats();

    const unlisten = events.syncEvent.listen((event) => {
      const type = event.payload.type;

      if (
        type === 'coin_state' ||
        type === 'puzzle_batch_synced' ||
        type === 'cat_info'
      ) {
        updateCats();
      }
    });

    return () => {
      unlisten.then((u) => u());
    };
  }, [updateCats]);

  const tokenActionHandlers = {
    onRefreshInfo: (assetId: string) => {
      commands
        .resyncCat({ asset_id: assetId })
        .then(() => {
          updateCats();
          toast.success(t`Refreshing token info...`);
        })
        .catch(addError);
    },
    onToggleVisibility: (asset: TokenRecord) => {
      if (!asset.asset_id) return;
      const updatedToken = tokens.find(
        (token) => token.asset_id === asset.asset_id,
      );
      if (!updatedToken) return;

      updatedToken.visible = !updatedToken.visible;
      commands
        .updateCat({ record: updatedToken })
        .then(() => updateCats())
        .catch(addError);
    },
  };

  const xch = tokens.find((token) => token.asset_id === null);

  return (
    <>
      <Header
        title={
          <span className='flex min-w-0 items-center gap-2'>
            <span className='truncate'>
              <Trans>Wallet</Trans>
            </span>
            <WalletKindBadge
              access={
                isVault
                  ? 'vault'
                  : isWatchOnly
                    ? 'watch'
                    : isReadOnly
                      ? 'cold'
                      : null
              }
            />
          </span>
        }
      />
      <Container>
        <div className='mx-auto w-full max-w-3xl space-y-4'>
          {walletState.sync.synced_coins < walletState.sync.total_coins && (
            <Alert role='status'>
              <InfoIcon className='h-4 w-4' aria-hidden='true' />
              <AlertTitle>
                <Trans>Syncing in progress...</Trans>
              </AlertTitle>
              <AlertDescription>
                <Trans>
                  The wallet is still syncing. Balances may not be accurate
                  until it completes.
                </Trans>
              </AlertDescription>
            </Alert>
          )}
          {isVault && <VaultNotices />}

          <Panel>
            <div>
              <h2 className='text-sm text-muted-foreground'>
                <Trans>Balance</Trans>
              </h2>
              <p className='text-3xl font-semibold wrap-anywhere'>
                {xch ? (
                  <>
                    <NumberFormat
                      value={fromMojos(xch.balance, xch.precision)}
                      minimumFractionDigits={0}
                      maximumFractionDigits={xch.precision}
                    />{' '}
                    {xch.ticker}
                  </>
                ) : (
                  '…'
                )}
              </p>
              {fiatCurrency && totalInFiat > 0 && (
                <div className='flex items-center gap-1.5 text-sm text-muted-foreground'>
                  <span>
                    <Trans>
                      About{' '}
                      <NumberFormat
                        value={totalInFiat}
                        style='currency'
                        currency={fiatCurrency}
                      />{' '}
                      with all tokens
                    </Trans>
                  </span>
                  <Tooltip>
                    <TooltipTrigger
                      type='button'
                      aria-label={t`About this estimate`}
                    >
                      <InfoIcon className='h-4 w-4' aria-hidden='true' />
                    </TooltipTrigger>
                    <TooltipContent>
                      <Trans>
                        This is an estimate only and does not account for
                        liquidity
                      </Trans>
                    </TooltipContent>
                  </Tooltip>
                </div>
              )}
            </div>
            <div className='grid grid-cols-[repeat(auto-fit,minmax(5.75rem,1fr))] gap-2 [&_button]:h-auto [&_button]:min-h-11 [&_button]:w-full [&_button]:px-2 [&_button]:whitespace-normal'>
              <ReadOnlyButton onClick={() => navigate('/wallet/send/xch')}>
                <ArrowUpRight
                  className='mr-1.5 h-4 w-4 shrink-0'
                  aria-hidden='true'
                />
                <Trans>Send</Trans>
              </ReadOnlyButton>
              <Button variant='outline' onClick={() => setIsReceiveOpen(true)}>
                <ArrowDownLeft
                  className='mr-1.5 h-4 w-4 shrink-0'
                  aria-hidden='true'
                />
                <Trans>Receive</Trans>
              </Button>
              {offersEnabled && (
                <ReadOnlyButton
                  variant='outline'
                  requiresSigning
                  onClick={() => navigate('/offers/make')}
                >
                  <Handshake
                    className='mr-1.5 h-4 w-4 shrink-0'
                    aria-hidden='true'
                  />
                  <Trans>Offer</Trans>
                </ReadOnlyButton>
              )}
            </div>
          </Panel>

          <div className='flex flex-wrap items-center gap-x-4 gap-y-2'>
            <ReadOnlyButton
              variant='outline'
              onClick={() => navigate('/wallet/issue-token')}
              aria-label={t`Issue new token`}
              className='min-h-11'
            >
              <Coins className='mr-2 h-4 w-4' aria-hidden='true' />
              <Trans>Issue Token</Trans>
            </ReadOnlyButton>
            {isTransactionDisabled && !isVault && (
              <p role='status' className='text-sm text-muted-foreground'>
                <Trans>Open a wallet with signing keys to issue a token.</Trans>
              </p>
            )}
          </div>

          <Panel
            title={<Trans>Tokens</Trans>}
            action={
              <TokenOptions
                query={params.search}
                setQuery={(value) => setParams({ search: value })}
                viewMode={viewMode}
                setViewMode={(value) => setParams({ viewMode: value })}
                sortMode={sortMode}
                setSortMode={(value) => setParams({ sortMode: value })}
                showZeroBalanceTokens={showZeroBalanceTokens}
                setShowZeroBalanceTokens={(value) =>
                  setParams({ showZeroBalanceTokens: value })
                }
                showHiddenCats={showHiddenCats}
                setShowHiddenCats={(value) =>
                  setParams({ showHiddenCats: value })
                }
                onExport={() => exportTokens(shownTokens, fiatCurrency)}
              />
            }
          >
            {viewMode === 'grid' ? (
              <TokenGridView
                tokens={shownTokens}
                actionHandlers={tokenActionHandlers}
              />
            ) : (
              <TokenListView
                tokens={shownTokens}
                actionHandlers={tokenActionHandlers}
              />
            )}
          </Panel>

          <RecentActivity />
        </div>
      </Container>

      <ReceiveDialog open={isReceiveOpen} onOpenChange={setIsReceiveOpen} />
    </>
  );
}
