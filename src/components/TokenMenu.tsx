import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { useNetwork } from '@/hooks/useNetwork';
import { dexieAssetUrl } from '@/lib/urls';
import { getAssetDisplayName, toDecimal } from '@/lib/utils';
import { PricedTokenRecord } from '@/types/TokenViewProps';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { openUrl } from '@tauri-apps/plugin-opener';
import {
  CoinsIcon,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  MoreVertical,
  RefreshCw,
} from 'lucide-react';
import { toast } from 'react-toastify';

export interface TokenActionHandlers {
  onRefreshInfo?: (assetId: string) => void;
  onToggleVisibility?: (asset: PricedTokenRecord) => void;
}

/** What can be done with a token from the wallet page. */
export function TokenMenu({
  record,
  actionHandlers,
}: {
  record: PricedTokenRecord;
  actionHandlers?: TokenActionHandlers;
}) {
  const { isTestnet } = useNetwork();
  const balance = toDecimal(record.balance, record.precision);
  const name = getAssetDisplayName(record.name, record.ticker, 'token');

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant='ghost'
          size='icon'
          className='shrink-0'
          aria-label={t`Options for ${name}`}
        >
          <MoreVertical className='h-4 w-4' aria-hidden='true' />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align='end'>
        {record.asset_id !== null && (
          <>
            {actionHandlers?.onRefreshInfo && (
              <DropdownMenuItem
                onClick={() => {
                  if (!record.asset_id) return;
                  actionHandlers.onRefreshInfo?.(record.asset_id);
                }}
              >
                <RefreshCw className='mr-2 h-4 w-4' aria-hidden='true' />
                <Trans>Refresh Info</Trans>
              </DropdownMenuItem>
            )}
            {actionHandlers?.onToggleVisibility && (
              <DropdownMenuItem
                onClick={() => actionHandlers.onToggleVisibility?.(record)}
              >
                {record.visible ? (
                  <EyeOff className='mr-2 h-4 w-4' aria-hidden='true' />
                ) : (
                  <Eye className='mr-2 h-4 w-4' aria-hidden='true' />
                )}
                {record.visible ? <Trans>Hide</Trans> : <Trans>Show</Trans>}{' '}
                <Trans>Asset</Trans>
              </DropdownMenuItem>
            )}
            {record.asset_id && (
              <DropdownMenuItem
                onClick={() => {
                  openUrl(
                    dexieAssetUrl(record.asset_id ?? '', isTestnet),
                  ).catch((error) => {
                    toast.error(t`Failed to open dexie.space: ${error}`);
                  });
                }}
              >
                <ExternalLink className='mr-2 h-4 w-4' aria-hidden='true' />
                <Trans>View on dexie</Trans>
              </DropdownMenuItem>
            )}
            {record.asset_id && (
              <DropdownMenuItem
                onClick={() => {
                  if (!record.asset_id) return;
                  navigator.clipboard.writeText(record.asset_id);
                  toast.success(t`Asset ID copied to clipboard`);
                }}
              >
                <Copy className='mr-2 h-4 w-4' aria-hidden='true' />
                <Trans>Copy Asset ID</Trans>
              </DropdownMenuItem>
            )}
          </>
        )}
        <DropdownMenuItem
          onClick={() => {
            navigator.clipboard.writeText(balance.toString());
            toast.success(t`Balance copied to clipboard`);
          }}
        >
          <CoinsIcon className='mr-2 h-4 w-4' aria-hidden='true' />
          <Trans>Copy Balance</Trans>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
