import { fromMojos, toDecimal } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { BadgeMinus, BadgePlus, BoxIcon, ForwardIcon } from 'lucide-react';
import { TransactionOutput, TransactionSummary, Unit } from '../bindings';
import { formatNumber } from '../i18n';
import { AddressLabels } from './AddressLabels';
import { Badge } from './ui/badge';
import { UndeclaredFeeAlert } from './UndeclaredFeeAlert';

interface SpentCoin {
  sort: number;
  badge: string;
  label: string;
  coinId: string;
  /** Whether it's a CAT that its issuer can take back. */
  isRevocable?: boolean;
}

interface CreatedCoin {
  sort: number;
  badge: string;
  label: string;
  address: string;
  /** Whether the output comes back to this wallet (change, or a self-send). */
  toSelf: boolean;
  /** Identifies the asset: XCH, a CAT's asset ID, or a singleton's ID. */
  assetKey: string;
  /** Whether it's a CAT that its issuer can take back. */
  isRevocable?: boolean;
  /** Raw amount and display unit, for fungible assets (XCH and CATs) only. */
  fungible?: FungibleAmount;
}

interface FungibleAmount {
  mojos: BigNumber;
  precision: number;
  ticker: string;
}

// Export AdvancedSummary for use in WalletConnectContext
export interface AdvancedTransactionSummaryProps {
  summary: TransactionSummary;
}

export function AdvancedTransactionSummary({
  summary,
}: AdvancedTransactionSummaryProps) {
  const walletState = useWalletState();

  const { spent, created } = calculateTransaction(
    walletState.sync.unit,
    summary,
  );

  return (
    <div className='flex flex-col gap-1.5'>
      <UndeclaredFeeAlert
        fee={summary.fee}
        declaredFee={summary.declared_fee}
        unit={walletState.sync.unit}
      />
      <div className='flex flex-col gap-2 w-full font-medium text-left text-card-foreground bg-card border border-border shadow-card p-2 rounded-lg'>
        <div className='flex items-center gap-2 text-lg'>
          <BadgeMinus className='w-6 h-6' aria-hidden='true' />
          <span>
            <Trans>Spent Coins</Trans>
          </span>
        </div>
        <div className='flex flex-col gap-2'>
          {spent
            .sort((a, b) => a.sort - b.sort)
            .map((spent) => (
              <div
                key={spent.coinId}
                className='flex flex-col gap-1 border border-border p-1.5 rounded-md bg-card/50'
              >
                <div className='flex items-center gap-2'>
                  <Badge className='max-w-[100px]'>
                    <span className='truncate'>{spent.badge}</span>
                  </Badge>
                  <span>{spent.label}</span>
                  {spent.isRevocable && <RevocableLabel />}
                </div>
                <div className='flex items-center gap-1'>
                  <BoxIcon
                    className='w-4 h-4 text-muted-foreground'
                    aria-hidden='true'
                  />
                  <div className='truncate text-muted-foreground text-sm'>
                    {spent.coinId}
                  </div>
                </div>
              </div>
            ))}
        </div>
      </div>
      <div className='flex flex-col gap-2 w-full font-medium text-left text-card-foreground bg-card border border-border shadow-card p-2 rounded-lg'>
        <div className='flex items-center gap-2 text-lg'>
          <BadgePlus className='w-6 h-6' aria-hidden='true' />
          <span>
            <Trans>Transaction Output</Trans>
          </span>
        </div>
        <div className='flex flex-col gap-2'>
          {!BigNumber(summary.fee || 0).isZero() && (
            <div className='flex flex-col gap-1 border border-border p-1.5 rounded-md bg-card/50'>
              <div className='flex items-center gap-2'>
                <Badge>
                  <Trans>Fee</Trans>
                </Badge>
                <span>
                  {toDecimal(summary.fee, walletState.sync.unit.precision)}{' '}
                  {walletState.sync.unit.ticker}
                </span>
              </div>
            </div>
          )}
          {created
            .sort((a, b) => a.sort - b.sort)
            .map((created) => (
              <div
                key={created.label}
                className='flex flex-col gap-1 border border-border p-1.5 rounded-md bg-card/50'
              >
                <div className='flex items-center gap-2'>
                  <Badge className='max-w-[100px]'>
                    <span className='truncate'>{created.badge}</span>
                  </Badge>
                  <span>{created.label}</span>
                  {created.isRevocable && <RevocableLabel />}
                </div>
                <div className='flex items-center gap-1'>
                  <ForwardIcon
                    className='w-4 h-4 text-muted-foreground'
                    aria-hidden='true'
                  />
                  <div className='truncate text-muted-foreground text-sm'>
                    {created.address}
                  </div>
                  <AddressLabels address={created.address} compact />
                </div>
              </div>
            ))}
        </div>
      </div>
    </div>
  );
}

function RevocableLabel() {
  return (
    <span className='text-sm text-amber-500'>
      <Trans>Revocable</Trans>
    </span>
  );
}

export interface CalculatedTransaction {
  spent: SpentCoin[];
  created: CreatedCoin[];
}

export function calculateTransaction(
  xch: Unit,
  summary: TransactionSummary,
): CalculatedTransaction {
  const spent: SpentCoin[] = [];
  const created: CreatedCoin[] = [];

  const inputs = summary.inputs || [];
  const inputCoinIds = new Set(inputs.map((input) => input.coin_id));
  const outputCoinIds = new Set(
    inputs.flatMap((input) => input.outputs.map((output) => output.coin_id)),
  );

  const addXch = (output: TransactionOutput) => {
    const fungible = {
      mojos: BigNumber(output.amount),
      precision: xch.precision,
      ticker: xch.ticker,
    };

    created.push({
      badge: 'Chia',
      label: formatFungibleAmount(fungible),
      assetKey: 'xch',
      fungible,
      ...outputRecipient(output),
      sort: 1,
    });
  };

  // Only an odd amount is the singleton itself. Anything else it creates is XCH.
  const isSingleton = (output: TransactionOutput) =>
    BigNumber(output.amount).mod(2).eq(1);

  for (const input of inputs) {
    const isEphemeral = outputCoinIds.has(input.coin_id);

    if (input.asset && !input.asset.asset_id) {
      if (!isEphemeral) {
        spent.push({
          badge: 'Chia',
          label: `${formatNumber({
            value: fromMojos(input.amount, xch.precision),
            minimumFractionDigits: 0,
            maximumFractionDigits: xch.precision,
          })} ${xch.ticker}`,
          coinId: input.coin_id,
          sort: 1,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          continue;
        }

        addXch(output);
      }
    }

    if (input.asset?.kind === 'token' && input.asset.asset_id) {
      const ticker = input.asset.ticker || 'CAT';
      const isRevocable = !!input.asset.revocation_address;

      if (!isEphemeral) {
        spent.push({
          badge: `CAT ${input.asset.name ?? input.asset.ticker ?? input.asset.asset_id}`,
          label: `${formatNumber({
            value: fromMojos(input.amount, 3),
            minimumFractionDigits: 0,
            maximumFractionDigits: 3,
          })} ${ticker}`,
          coinId: input.coin_id,
          isRevocable,
          sort: 2,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          continue;
        }

        const fungible = {
          mojos: BigNumber(output.amount),
          precision: 3,
          ticker,
        };

        created.push({
          badge: `CAT ${input.asset.name ?? input.asset.ticker ?? input.asset.asset_id}`,
          label: formatFungibleAmount(fungible),
          assetKey: `cat:${input.asset.asset_id}`,
          fungible,
          isRevocable,
          ...outputRecipient(output),
          sort: 2,
        });
      }
    }

    if (input.asset?.kind === 'did') {
      if (!isEphemeral) {
        spent.push({
          badge: t`Profile`,
          label: input.asset.name ?? t`Unnamed`,
          coinId: input.coin_id,
          sort: 3,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          continue;
        }

        if (isSingleton(output)) {
          created.push({
            badge: t`Profile`,
            label: input.asset.name ?? t`Unnamed`,
            assetKey: `did:${input.asset.asset_id ?? input.coin_id}`,
            ...outputRecipient(output),
            sort: 3,
          });
        } else if (!BigNumber(output.amount).isZero()) {
          addXch(output);
        }
      }
    }

    if (input.asset?.kind === 'nft') {
      if (!isEphemeral) {
        spent.push({
          badge: 'NFT',
          label: input.asset.name ?? t`Unknown`,
          coinId: input.coin_id,
          sort: 4,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          continue;
        }

        if (isSingleton(output)) {
          created.push({
            badge: 'NFT',
            label: input.asset.name ?? t`Unknown`,
            assetKey: `nft:${input.asset.asset_id ?? input.coin_id}`,
            ...outputRecipient(output),
            sort: 4,
          });
        } else if (!BigNumber(output.amount).isZero()) {
          addXch(output);
        }
      }
    }

    if (input.asset?.kind === 'option') {
      if (!isEphemeral) {
        spent.push({
          badge: 'Option',
          label: input.asset.name ?? t`Untitled`,
          coinId: input.coin_id,
          sort: 5,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          continue;
        }

        if (isSingleton(output)) {
          created.push({
            badge: 'Option',
            label: input.asset.name ?? t`Untitled`,
            assetKey: `option:${input.asset.asset_id ?? input.coin_id}`,
            ...outputRecipient(output),
            sort: 5,
          });
        } else if (!BigNumber(output.amount).isZero()) {
          addXch(output);
        }
      }
    }
  }
  return { spent, created };
}

function outputRecipient(output: TransactionOutput) {
  const toSelf = !output.burning && output.receiving;

  return {
    address: output.burning
      ? t`Permanently Burned`
      : toSelf
        ? t`You`
        : output.address,
    toSelf,
  };
}

function formatFungibleAmount({ mojos, precision, ticker }: FungibleAmount) {
  return `${formatNumber({
    value: fromMojos(mojos, precision),
    minimumFractionDigits: 0,
    maximumFractionDigits: precision,
  })} ${ticker}`;
}

export interface SentAssetGroup {
  key: string;
  badge: string;
  /** The formatted total for fungible assets, or the asset's label otherwise. */
  total: string;
  /** Each recipient once, in the order they first appear. */
  recipients: string[];
}

/**
 * Groups the coins sent to other recipients by asset for the confirmation
 * summary, leaving out outputs that come back to this wallet. Fungible totals
 * are summed from the raw amounts of every output, including repeated outputs
 * to the same address, and only the final total is formatted.
 */
export function groupSentAssets(created: CreatedCoin[]): SentAssetGroup[] {
  const groups = new Map<
    string,
    { coin: CreatedCoin; total?: FungibleAmount; recipients: Set<string> }
  >();

  for (const coin of [...created].sort((a, b) => a.sort - b.sort)) {
    if (coin.toSelf) continue;

    const group = groups.get(coin.assetKey);

    if (!group) {
      groups.set(coin.assetKey, {
        coin,
        total: coin.fungible,
        recipients: new Set([coin.address]),
      });
      continue;
    }

    group.recipients.add(coin.address);
    if (group.total && coin.fungible) {
      group.total = {
        ...group.total,
        mojos: group.total.mojos.plus(coin.fungible.mojos),
      };
    }
  }

  return [...groups].map(([key, { coin, total, recipients }]) => ({
    key,
    badge: coin.badge,
    total: total ? formatFungibleAmount(total) : coin.label,
    recipients: [...recipients],
  }));
}
