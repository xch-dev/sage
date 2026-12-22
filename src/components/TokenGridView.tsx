import { NumberFormat } from '@/components/NumberFormat';
import { usePrices } from '@/hooks/usePrices';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { formatFiatPrice, fromMojos, getAssetDisplayName } from '@/lib/utils';
import { TokenViewProps } from '@/types/TokenViewProps';
import { t } from '@lingui/core/macro';
import { Link } from 'react-router-dom';
import { AssetIcon } from './AssetIcon';
import { TokenActionHandlers, TokenMenu } from './TokenMenu';

type TokenGridViewProps = TokenViewProps & {
  actionHandlers?: TokenActionHandlers;
};

export function TokenGridView({ tokens, actionHandlers }: TokenGridViewProps) {
  const { fiatCurrency } = usePrices();

  return (
    <div role='region' aria-label={t`Token Grid`} className='relative w-full'>
      <div className='grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3'>
        {tokens.map((token) => {
          return (
            <Link
              key={token.asset_id ?? 'xch'}
              to={`/wallet/token/${token.asset_id ?? 'xch'}`}
            >
              <Card
                className={`border transition-colors ${!token.visible ? 'opacity-50 grayscale' : ''}`}
              >
                <CardHeader className='flex flex-row items-center justify-between space-y-0 p-4 pb-2 space-x-2'>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <CardTitle className='text-md font-medium truncate'>
                        {getAssetDisplayName(token.name, token.ticker, 'token')}
                      </CardTitle>
                    </TooltipTrigger>
                    <TooltipContent>
                      {getAssetDisplayName(token.name, token.ticker, 'token')}
                    </TooltipContent>
                  </Tooltip>

                  <AssetIcon asset={{ ...token, kind: 'token' }} size='sm' />
                </CardHeader>
                <CardContent className='flex flex-col gap-1 p-4 pt-0'>
                  {/* Only the number truncates, so the ticker stays visible for large balances. */}
                  <div
                    className='flex gap-1.5 text-xl font-medium'
                    title={`${fromMojos(token.balance, token.precision)} ${token.ticker ?? ''}`.trim()}
                  >
                    <span className='truncate min-w-0'>
                      <NumberFormat
                        value={fromMojos(token.balance, token.precision)}
                        minimumFractionDigits={0}
                        maximumFractionDigits={token.precision}
                      />
                    </span>
                    {token.ticker && (
                      <span className='shrink-0'>{token.ticker}</span>
                    )}
                  </div>
                  <div className='flex justify-between items-center text-sm text-muted-foreground'>
                    {fiatCurrency ? (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <div>
                            ~
                            <NumberFormat
                              value={token.balanceInFiat}
                              style='currency'
                              currency={fiatCurrency}
                            />
                          </div>
                        </TooltipTrigger>
                        <TooltipContent>
                          <span>
                            1 {token.ticker ?? 'CAT'}{' '}
                            {formatFiatPrice(token.priceInFiat, fiatCurrency)}
                          </span>
                        </TooltipContent>
                      </Tooltip>
                    ) : (
                      <div />
                    )}
                    {/* The card is a link, which the menu's clicks shouldn't follow. */}
                    <span onClick={(event) => event.preventDefault()}>
                      <TokenMenu
                        record={token}
                        actionHandlers={actionHandlers}
                      />
                    </span>
                  </div>
                </CardContent>
              </Card>
            </Link>
          );
        })}
      </div>
    </div>
  );
}
