import {
  commands,
  events,
  PendingTransactionRecord,
  TransactionRecord,
} from '@/bindings';
import { NumberFormat } from '@/components/NumberFormat';
import { Panel } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { useErrors } from '@/hooks/useErrors';
import {
  AssetChange,
  hasExternalCoins,
  partialOfferCoinIds,
  transactionChanges,
  TransactionDirection,
} from '@/lib/transactionChanges';
import { formatTimestamp, fromMojos, getAssetDisplayName } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { ReactNode, useEffect, useState } from 'react';
import { Link } from 'react-router-dom';

const RECENT_COUNT = 5;
/** A transaction can change any number of assets, but a row only has room for a few. */
const MAX_CHANGES = 2;

/** The latest transactions, with the ones that are still waiting to confirm first. */
export function RecentActivity() {
  const { addError } = useErrors();
  const [activity, setActivity] = useState<{
    pending: PendingTransactionRecord[];
    confirmed: TransactionRecord[];
    offerCoinIds: ReadonlySet<string>;
  } | null>(null);

  useEffect(() => {
    // The latest request, since an older one can take longer.
    let latest = 0;

    const update = async () => {
      const request = ++latest;
      const [{ transactions: pending }, { transactions: confirmed }] =
        await Promise.all([
          commands.getPendingTransactions({}),
          commands.getTransactions({
            offset: 0,
            limit: RECENT_COUNT,
            ascending: false,
            find_value: null,
          }),
        ]);
      const transactions = [...pending, ...confirmed];
      const offers = transactions.some(hasExternalCoins)
        ? (await commands.getOffers({ kind: 'partial' })).offers
        : [];
      if (request !== latest) return;

      setActivity({
        pending,
        confirmed,
        offerCoinIds: partialOfferCoinIds(offers, transactions),
      });
    };

    update().catch(addError);

    const unlisten = events.syncEvent.listen((event) => {
      switch (event.payload.type) {
        case 'coin_state':
        case 'cat_info':
        case 'did_info':
        case 'nft_data':
        case 'puzzle_batch_synced':
        case 'transaction_failed':
          update().catch(addError);
      }
    });

    return () => {
      latest = -1;
      unlisten.then((u) => u());
    };
  }, [addError]);

  const isEmpty =
    activity !== null &&
    activity.pending.length === 0 &&
    activity.confirmed.length === 0;

  return (
    <Panel
      title={<Trans>Recent Activity</Trans>}
      action={
        <Button variant='ghost' size='sm' className='-mr-3' asChild>
          <Link to='/transactions'>
            <Trans>See All</Trans>
          </Link>
        </Button>
      }
    >
      {isEmpty && (
        <p className='text-sm text-muted-foreground'>
          <Trans>Nothing yet. What you send and receive shows up here.</Trans>
        </p>
      )}
      {activity && !isEmpty && (
        <ul className='divide-y'>
          {activity.pending.map((transaction) => (
            <ActivityRow
              key={transaction.transaction_id}
              {...transactionChanges(transaction, activity.offerCoinIds)}
              to='/transactions'
              status={<Trans>Waiting to confirm</Trans>}
            />
          ))}
          {activity.confirmed
            .slice(0, Math.max(0, RECENT_COUNT - activity.pending.length))
            .map((transaction) => {
              const height = transaction.height;
              return (
                <ActivityRow
                  key={height}
                  {...transactionChanges(transaction, activity.offerCoinIds)}
                  to={`/transactions/${height}`}
                  status={
                    formatTimestamp(
                      transaction.timestamp,
                      'medium',
                      'short',
                    ) || <Trans>Block {height}</Trans>
                  }
                />
              );
            })}
        </ul>
      )}
    </Panel>
  );
}

function ActivityRow({
  changes,
  direction,
  to,
  status,
}: {
  changes: AssetChange[];
  direction: TransactionDirection;
  to: string;
  status: ReactNode;
}) {
  const shown = changes.slice(0, MAX_CHANGES);
  const hiddenCount = changes.length - shown.length;

  return (
    <li className='relative flex items-center gap-3 py-2.5 text-sm'>
      <div className='min-w-0 flex-1'>
        <Link
          to={to}
          className='font-medium outline-hidden after:absolute after:inset-0 hover:underline focus-visible:after:rounded-md focus-visible:after:ring-2 focus-visible:after:ring-ring'
        >
          {directionLabel(direction)}
        </Link>
        <div className='text-muted-foreground'>{status}</div>
      </div>
      <div className='max-w-[60%] min-w-0 text-right font-medium'>
        {shown.map((change) => (
          <div key={change.asset.asset_id} className='wrap-anywhere'>
            <ChangeAmount {...change} />
          </div>
        ))}
        {hiddenCount > 0 && (
          <div className='font-normal text-muted-foreground'>
            <Trans>and {hiddenCount} more</Trans>
          </div>
        )}
      </div>
    </li>
  );
}

function directionLabel(direction: TransactionDirection) {
  switch (direction) {
    case 'sent':
      return t`Sent`;
    case 'received':
      return t`Received`;
    case 'mixed':
      return t`Sent and received`;
    case 'moved':
      return t`Moved within this wallet`;
    case 'unaffected':
      return t`No change to this wallet`;
  }
}

function ChangeAmount({ asset, amount }: AssetChange) {
  const sign = amount.isNegative() ? '−' : '+';
  const name = getAssetDisplayName(asset.name, asset.ticker, asset.kind);

  // There's only one of anything that isn't a token, so its amount says nothing.
  if (asset.kind !== 'token') return `${sign} ${name}`;

  return (
    <>
      {sign}
      <NumberFormat
        value={fromMojos(amount.abs(), asset.precision)}
        minimumFractionDigits={0}
        maximumFractionDigits={asset.precision}
      />{' '}
      {asset.ticker ?? name}
    </>
  );
}
