import { commands, TransactionSummary } from '@/bindings';
import { AddressLabels } from '@/components/AddressLabels';
import { AssetIcon } from '@/components/AssetIcon';
import { CopyButton } from '@/components/CopyButton';
import { FiatAmount } from '@/components/FiatAmount';
import { DetailLine, Disclosure } from '@/components/PageLayout';
import {
  RevocableWarning,
  TakeBackWarning,
} from '@/components/RevocableWarning';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { UndeclaredFeeAlert } from '@/components/UndeclaredFeeAlert';
import { WalletEmoji } from '@/components/WalletEmoji';
import { useWallet } from '@/contexts/WalletContext';
import { useFeeRates } from '@/hooks/useFeeRates';
import { useTransactionSummary } from '@/hooks/useTransactionSummary';
import { addressPrefix } from '@/lib/addressLookup';
import {
  CalculatedTransaction,
  formatFungibleAmount,
  SentAssetGroup,
} from '@/lib/transactionSummary';
import { fromMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { AlertCircleIcon } from 'lucide-react';
import { ReactNode, useEffect, useState } from 'react';

interface TransactionReviewProps {
  summary: TransactionSummary;
  /**
   * Where the transaction comes from. This wallet spends its own coins in the ones it builds, but
   * one from an app or a file can spend other people's coins too, so nothing is said about what
   * this wallet pays, and its coins are listed without having to ask for them.
   */
  source: 'wallet' | 'external';
  /** Whether to show what's sent and who gets it, unless `children` already do. */
  showSent?: boolean;
  /** What the transaction does, for the ones that do more than send. */
  children?: ReactNode;
  /** Shown with the coins, for people who need the transaction itself. */
  rawData?: ReactNode;
}

/**
 * Everything there is to judge a transaction by, for every place one is approved: what leaves the
 * wallet, who gets it, what it costs and anything unusual about it, with the coins and raw data
 * behind "Details".
 */
export function TransactionReview({
  summary,
  source,
  showSent = true,
  children,
  rawData,
}: TransactionReviewProps) {
  const { transaction, sent } = useTransactionSummary(summary);

  return (
    <div className='space-y-4'>
      <TransactionWarnings
        summary={summary}
        unaccounted={transaction.unaccounted}
        changesVault={source === 'external' && transaction.changesVault}
        unidentified={transaction.unidentified}
      />

      {showSent && <SentAssets sent={sent} source={source} />}

      {children}

      <HandleRecipients handles={summary.handles ?? []} />

      <div className='space-y-2.5 rounded-lg border p-4'>
        {source === 'wallet' && <FromLine />}
        <FeeLine summary={summary} />
        {source === 'wallet' && showSent && (
          <RemainingLines sent={sent} fee={summary.fee} />
        )}
      </div>

      {/* Clear signing goes here: whether Sage checked that the transaction only does what's shown
          above, before the details that would otherwise be the only way to tell. */}

      <Disclosure
        label={<Trans>Details</Trans>}
        defaultOpen={source === 'external'}
      >
        <TransactionCoins transaction={transaction} fee={summary.fee} />
        {rawData}
      </Disclosure>
    </div>
  );
}

function useFormattedXch() {
  const { unit } = useWalletState().sync;
  return (mojos: BigNumber.Value) =>
    formatFungibleAmount({ ...unit, mojos: BigNumber(mojos) });
}

/** What the fee pays for the transaction's cost, which decides whether it gets confirmed. */
function feePerCost({ fee, cost }: TransactionSummary): BigNumber | null {
  return cost
    ? BigNumber(fee).dividedBy(cost).decimalPlaces(2, BigNumber.ROUND_DOWN)
    : null;
}

function TransactionWarnings({
  summary,
  unaccounted,
  changesVault,
  unidentified,
}: {
  summary: TransactionSummary;
  unaccounted: CalculatedTransaction['unaccounted'];
  changesVault: boolean;
  unidentified: CalculatedTransaction['unidentified'];
}) {
  const { unit } = useWalletState().sync;
  const ticker = unit.ticker;
  // Without the minimum, a low fee just isn't warned about.
  const minimum = useFeeRates()?.minimum_fee_per_cost ?? null;
  const rate = feePerCost(summary);
  const rateLabel = rate?.toString();
  const minimumLabel = minimum?.toString();

  return (
    <>
      {/* Adjust threshold as needed */}
      {BigNumber(summary.fee).isGreaterThan(1_000_000_000) && (
        <Alert variant='warning'>
          <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
          <AlertTitle>
            <Trans>High Transaction Fee</Trans>
          </AlertTitle>
          <AlertDescription>
            <Trans>Fee exceeds recommended maximum of 0.001 {ticker}</Trans>
          </AlertDescription>
        </Alert>
      )}

      {rate !== null && minimum !== null && rate.isLessThan(minimum) && (
        <Alert variant='warning'>
          <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
          <AlertTitle>
            <Trans>Low Transaction Fee</Trans>
          </AlertTitle>
          <AlertDescription>
            <Trans>
              The fee pays {rateLabel} mojos per cost, below the minimum of{' '}
              {minimumLabel}. The transaction may never be confirmed.
            </Trans>
          </AlertDescription>
        </Alert>
      )}

      <UndeclaredFeeAlert
        fee={summary.fee}
        declaredFee={summary.declared_fee}
        unit={unit}
      />

      {changesVault && (
        <Alert variant='warning'>
          <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
          <AlertTitle>
            <Trans>This changes the vault</Trans>
          </AlertTitle>
          <AlertDescription>
            <Trans>
              It does something to the vault itself, such as changing its keys,
              which isn&apos;t shown here.
            </Trans>
          </AlertDescription>
        </Alert>
      )}

      {unidentified.length > 0 && (
        <Alert variant='warning'>
          <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
          <AlertTitle>
            <Trans>Sage can&apos;t identify some of this</Trans>
          </AlertTitle>
          <AlertDescription className='wrap-anywhere'>
            <Trans>
              The following could be worth more than the {ticker} shown. Coins
              that Sage doesn&apos;t recognize can be tokens, NFTs, or anything
              else. Only approve this if you know what they are.
            </Trans>
            {unidentified.length > 3 && (
              <p className='mt-2'>
                <Plural
                  value={unidentified.length}
                  one='# coin:'
                  other='# coins:'
                />
              </p>
            )}
            <ul
              className={`mt-2 space-y-1 ${unidentified.length > 3 ? 'max-h-52 overflow-y-auto pr-1' : ''}`}
              tabIndex={unidentified.length > 3 ? 0 : undefined}
            >
              {unidentified.map(({ label, coinId }) => (
                <li key={coinId}>
                  <div className='font-medium'>{label}</div>
                  <div className='font-mono text-xs'>{coinId}</div>
                </li>
              ))}
            </ul>
          </AlertDescription>
        </Alert>
      )}

      {unaccounted.length > 0 && (
        <Alert variant='warning'>
          <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
          <AlertTitle>
            <Trans>Some of this isn&apos;t accounted for</Trans>
          </AlertTitle>
          <AlertDescription className='wrap-anywhere'>
            <Trans>
              If you approve this, you could lose the following. It isn&apos;t
              certain where it goes.
            </Trans>
            <ul className='mt-2 space-y-1'>
              {unaccounted.map(({ label, assetId, isRevocable }) => (
                <li key={assetId ?? 'xch'}>
                  <div className='font-medium'>{label}</div>
                  {assetId && (
                    <div className='font-mono text-xs'>{assetId}</div>
                  )}
                  {isRevocable && <RevocableWarning />}
                </li>
              ))}
            </ul>
          </AlertDescription>
        </Alert>
      )}
    </>
  );
}

function SentAssets({
  sent,
  source,
}: {
  sent: SentAssetGroup[];
  source: TransactionReviewProps['source'];
}) {
  if (sent.length === 0) {
    if (source === 'external') return null;

    return (
      <p className='rounded-lg border p-4 text-sm text-muted-foreground'>
        <Trans>No assets being sent to external recipients.</Trans>
      </p>
    );
  }

  return sent.map((group) => (
    <SentAsset key={group.key} group={group} source={source} />
  ));
}

function SentAsset({
  group,
  source,
}: {
  group: SentAssetGroup;
  source: TransactionReviewProps['source'];
}) {
  const { asset, fungible, recipients } = group;
  const recipientCount = recipients.length;

  return (
    <div className='rounded-lg border'>
      <div className='flex items-center gap-3 p-4'>
        <span className='flex h-9 w-9 shrink-0 items-center justify-center'>
          <AssetIcon asset={asset} size='lg' />
        </span>
        <div className='min-w-0 flex-1'>
          <div className='text-sm text-muted-foreground'>
            {source === 'wallet' ? (
              <Trans>You Send</Trans>
            ) : (
              <Trans>Sending</Trans>
            )}
            {!fungible && ` · ${group.badge}`}
          </div>
          <div className='text-xl font-semibold wrap-anywhere'>
            {group.total}
          </div>
          {/* A token's name and ticker can be anything, so its ID is what tells it apart. */}
          {asset.asset_id && (
            <div className='text-xs text-muted-foreground wrap-anywhere'>
              {fungible && asset.name && <div>{asset.name}</div>}
              <span className='font-mono'>{asset.asset_id}</span>
            </div>
          )}
        </div>
        {fungible && (
          <div className='shrink-0 text-sm text-muted-foreground'>
            <FiatAmount
              assetId={asset.asset_id}
              amount={fromMojos(fungible.mojos, fungible.precision).toString()}
            />
          </div>
        )}
      </div>
      <div className='border-t p-4'>
        <div className='mb-2 text-sm text-muted-foreground'>
          {recipientCount === 1 ? (
            <Trans>To</Trans>
          ) : (
            <Plural
              value={recipientCount}
              one='To # recipient'
              other='To # recipients'
            />
          )}
        </div>
        <ul
          className={`space-y-3 ${recipientCount > 3 ? 'max-h-52 overflow-y-auto pr-1' : ''}`}
          tabIndex={recipientCount > 3 ? 0 : undefined}
        >
          {recipients.map((recipient) => (
            <li key={recipient}>
              <Recipient address={recipient} />
            </li>
          ))}
        </ul>
        <CoinWarnings
          isRevocable={!!asset.revocation_address}
          warnings={group.warnings}
          className='mt-3'
        />
      </div>
    </div>
  );
}

function CoinWarnings({
  isRevocable,
  warnings,
  className,
}: {
  isRevocable?: boolean;
  warnings?: string[];
  className?: string;
}) {
  return (
    <>
      {isRevocable && <RevocableWarning className={className} />}
      {warnings?.map((warning) => (
        <TakeBackWarning key={warning} className={className}>
          {warning}
        </TakeBackWarning>
      ))}
    </>
  );
}

/** Who a coin goes to: the names an address is known by, then the whole address, since a lookalike
 *  can match its start and end. */
function Recipient({ address }: { address: string }) {
  // Something like "You" instead.
  if (addressPrefix(address) === null) {
    return <div className='text-sm font-medium'>{address}</div>;
  }

  return (
    <div className='flex items-start gap-2'>
      <div className='min-w-0 flex-1 space-y-1'>
        <AddressLabels address={address} />
        <div className='font-mono text-xs break-all'>{address}</div>
      </div>
      <CopyButton
        value={address}
        className='h-8 w-8 shrink-0'
        aria-label={t`Copy address`}
      />
    </div>
  );
}

function HandleRecipients({
  handles,
}: {
  handles: NonNullable<TransactionSummary['handles']>;
}) {
  if (handles.length === 0) return null;

  return (
    <div className='space-y-2.5 rounded-lg border p-4 text-sm'>
      <h3 className='font-medium'>
        <Trans>Handles</Trans>
      </h3>
      {handles.map((handle) => (
        <div key={handle.handle} className='space-y-1'>
          <div className='flex flex-wrap items-center gap-2'>
            <span className='font-medium wrap-anywhere'>@{handle.handle}</span>
            <Badge variant='outline'>
              {handle.cached ? (
                <Trans>Verified recently</Trans>
              ) : (
                <Trans>Verified</Trans>
              )}
            </Badge>
          </div>
          <div className='font-mono text-xs break-all'>{handle.address}</div>
          <HandleUpdatedHeight height={handle.updated_height} />
        </div>
      ))}
      <p className='text-xs text-muted-foreground'>
        <Trans>
          Handles are checked again before submitting. If any resolve to a
          different address by then, nothing is sent.
        </Trans>
      </p>
    </div>
  );
}

function HandleUpdatedHeight({ height }: { height: number }) {
  const updatedHeight = height.toLocaleString();

  return (
    <div className='text-xs text-muted-foreground'>
      <Trans>Last updated at height {updatedHeight}</Trans>
    </div>
  );
}

function FromLine() {
  const { wallet } = useWallet();
  if (!wallet) return null;

  return (
    <DetailLine label={<Trans>From</Trans>}>
      {wallet.emoji && (
        <WalletEmoji emoji={wallet.emoji} className='mr-1 text-sm' />
      )}
      {wallet.name}
    </DetailLine>
  );
}

function FeeLine({ summary }: { summary: TransactionSummary }) {
  const formatXch = useFormattedXch();
  const isFree = BigNumber(summary.fee).isZero();
  const rate = feePerCost(summary)?.toString();

  return (
    <DetailLine label={<Trans>Network Fee</Trans>}>
      {isFree ? <Trans>None</Trans> : formatXch(summary.fee)}
      {!isFree && rate !== undefined && (
        <div className='text-xs font-normal text-muted-foreground'>
          <Trans>{rate} mojos per cost</Trans>
        </div>
      )}
    </DetailLine>
  );
}

/** What's left of each token once the transaction confirms. */
function RemainingLines({
  sent,
  fee,
}: {
  sent: SentAssetGroup[];
  fee: TransactionSummary['fee'];
}) {
  const [remaining, setRemaining] = useState<{ key: string; amount: string }[]>(
    [],
  );

  useEffect(() => {
    let cancelled = false;

    Promise.all(
      sent.map(async ({ key, asset, fungible }) => {
        if (!fungible) return null;

        const { token } = await commands.getToken({ asset_id: asset.asset_id });
        if (!token) return null;

        const left = BigNumber(token.balance)
          .minus(fungible.mojos)
          .minus(asset.asset_id === null ? fee : 0);

        // The balance can't cover it if the coins were spent since.
        return left.isNegative()
          ? null
          : { key, amount: formatFungibleAmount({ ...fungible, mojos: left }) };
      }),
    )
      .then((lines) => {
        if (!cancelled) setRemaining(lines.filter((line) => line !== null));
      })
      // It's only a convenience, so the transaction can be judged without it.
      .catch(() => undefined);

    return () => {
      cancelled = true;
      setRemaining([]);
    };
  }, [sent, fee]);

  if (remaining.length === 0) return null;

  return (
    <DetailLine label={<Trans>Remaining Balance</Trans>}>
      {remaining.map(({ key, amount }) => (
        <div key={key}>{amount}</div>
      ))}
    </DetailLine>
  );
}

function TransactionCoins({
  transaction: { spent, created },
  fee,
}: {
  transaction: CalculatedTransaction;
  fee: TransactionSummary['fee'];
}) {
  const formatXch = useFormattedXch();

  return (
    <>
      <section className='space-y-2'>
        <h3 className='text-sm font-semibold'>
          <Trans>Spent Coins</Trans>
        </h3>
        {spent.length === 0 && (
          <p className='text-sm text-muted-foreground'>
            <Trans>No coins being spent.</Trans>
          </p>
        )}
        {spent.map((coin) => (
          <CoinRow
            key={`${coin.coinId}-${coin.badge}`}
            badge={coin.badge}
            label={coin.label}
            isRevocable={coin.isRevocable}
          >
            <span className='min-w-0 flex-1 font-mono break-all'>
              {coin.coinId}
            </span>
            <CopyButton
              value={coin.coinId}
              className='h-8 w-8 shrink-0'
              aria-label={t`Copy coin ID`}
            />
          </CoinRow>
        ))}
      </section>

      <section className='space-y-2'>
        <h3 className='text-sm font-semibold'>
          <Trans>Transaction Output</Trans>
        </h3>
        {!BigNumber(fee).isZero() && (
          <CoinRow badge={<Trans>Fee</Trans>} label={formatXch(fee)} />
        )}
        {created.map((coin) => (
          <CoinRow
            key={`${coin.coinId}-${coin.badge}`}
            badge={coin.badge}
            label={coin.label}
            isRevocable={coin.isRevocable}
            warnings={coin.warnings}
          >
            <div className='min-w-0 flex-1'>
              <Recipient address={coin.address} />
            </div>
          </CoinRow>
        ))}
      </section>
    </>
  );
}

function CoinRow({
  badge,
  label,
  isRevocable,
  warnings,
  children,
}: {
  badge: ReactNode;
  label: ReactNode;
  isRevocable?: boolean;
  warnings?: string[];
  children?: ReactNode;
}) {
  return (
    <div className='space-y-1.5 rounded-md border p-2 text-sm'>
      <div className='flex items-start justify-between gap-2'>
        <Badge
          variant='outline'
          className='max-w-[60%] min-w-0 wrap-anywhere whitespace-normal'
        >
          {badge}
        </Badge>
        <span className='min-w-0 text-right font-medium wrap-anywhere'>
          {label}
        </span>
      </div>
      <CoinWarnings isRevocable={isRevocable} warnings={warnings} />
      {children && (
        <div className='flex items-start gap-1.5 text-xs text-muted-foreground'>
          {children}
        </div>
      )}
    </div>
  );
}
