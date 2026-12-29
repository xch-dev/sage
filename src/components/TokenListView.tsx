import { NumberFormat } from '@/components/NumberFormat';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { usePrices } from '@/hooks/usePrices';
import { formatFiatPrice, fromMojos, getAssetDisplayName } from '@/lib/utils';
import { PricedTokenRecord, TokenViewProps } from '@/types/TokenViewProps';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { CircleAlertIcon } from 'lucide-react';
import { Link } from 'react-router-dom';
import { AssetIcon } from './AssetIcon';
import { TokenActionHandlers, TokenMenu } from './TokenMenu';

type TokenListViewProps = TokenViewProps & {
  actionHandlers: TokenActionHandlers;
};

export function TokenListView({ tokens, actionHandlers }: TokenListViewProps) {
  return (
    <ul className='divide-y' aria-label={t`Token list`}>
      {tokens.map((token) => (
        <TokenRow
          key={token.asset_id ?? 'xch'}
          token={token}
          actionHandlers={actionHandlers}
        />
      ))}
    </ul>
  );
}

function TokenRow({
  token,
  actionHandlers,
}: {
  token: PricedTokenRecord;
  actionHandlers: TokenActionHandlers;
}) {
  const { fiatCurrency } = usePrices();
  const name = getAssetDisplayName(token.name, token.ticker, 'token');
  const hasPrice = fiatCurrency !== null && token.priceInFiat > 0;

  return (
    <li
      className={`relative flex items-center gap-3 py-2.5 ${!token.visible && token.asset_id !== null ? 'opacity-50' : ''}`}
    >
      <span className='flex h-9 w-9 shrink-0 items-center justify-center'>
        <AssetIcon asset={{ ...token, kind: 'token' }} size='md' />
      </span>
      <div className='min-w-0 flex-1 text-sm'>
        <div className='flex items-center gap-1'>
          {/* Covers the whole row, under the buttons in it. */}
          <Link
            to={`/wallet/token/${token.asset_id ?? 'xch'}`}
            title={name}
            className='truncate rounded-sm font-medium outline-hidden after:absolute after:inset-0 hover:underline focus-visible:after:rounded-md focus-visible:after:ring-2 focus-visible:after:ring-ring'
          >
            {name}
          </Link>
          {token.revocation_address && (
            <Tooltip delayDuration={200}>
              <TooltipTrigger
                className='relative z-10 shrink-0'
                aria-label={t`The issuer can take this token back at any time.`}
              >
                <CircleAlertIcon
                  className='h-4 w-4 text-yellow-600'
                  aria-hidden='true'
                />
              </TooltipTrigger>
              <TooltipContent>
                <Trans>The issuer can take this token back at any time.</Trans>
              </TooltipContent>
            </Tooltip>
          )}
        </div>
        <div className='truncate text-muted-foreground'>
          {token.ticker}
          {token.ticker && hasPrice && ' · '}
          {hasPrice && formatFiatPrice(token.priceInFiat, fiatCurrency)}
        </div>
      </div>
      <div className='max-w-[50%] min-w-0 text-right text-sm'>
        <div className='font-medium wrap-anywhere'>
          <NumberFormat
            value={fromMojos(token.balance, token.precision)}
            minimumFractionDigits={0}
            maximumFractionDigits={token.precision}
          />
        </div>
        {hasPrice && (
          <div className='text-muted-foreground'>
            <NumberFormat
              value={token.balanceInFiat}
              style='currency'
              currency={fiatCurrency}
            />
          </div>
        )}
      </div>
      <div className='relative z-10 -mr-2 shrink-0'>
        <TokenMenu record={token} actionHandlers={actionHandlers} />
      </div>
    </li>
  );
}
