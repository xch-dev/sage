import { fromMojos, toDecimal } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { BadgeMinus, BadgePlus, BoxIcon, ForwardIcon } from 'lucide-react';
import {
  Amount,
  TransactionInput,
  TransactionOutput,
  TransactionSummary,
  Unit,
} from '../bindings';
import { formatNumber } from '../i18n';
import { AddressLabels } from './AddressLabels';
import { RevocableWarning, TakeBackWarning } from './RevocableWarning';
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
  coinId: string;
  address: string;
  /** Whether the output comes back to this wallet (change, or a self-send). */
  toSelf: boolean;
  /** What others can still do with the output. */
  warnings: string[];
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
                key={`${spent.coinId}-${spent.badge}`}
                className='flex flex-col gap-1 border border-border p-1.5 rounded-md bg-card/50'
              >
                <div className='flex items-center gap-2'>
                  <Badge className='max-w-[100px]'>
                    <span className='truncate'>{spent.badge}</span>
                  </Badge>
                  <span>{spent.label}</span>
                </div>
                {spent.isRevocable && <RevocableWarning />}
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
                key={`${created.coinId}-${created.badge}`}
                className='flex flex-col gap-1 border border-border p-1.5 rounded-md bg-card/50'
              >
                <div className='flex items-center gap-2'>
                  <Badge className='max-w-[100px]'>
                    <span className='truncate'>{created.badge}</span>
                  </Badge>
                  <span>{created.label}</span>
                </div>
                {created.isRevocable && <RevocableWarning />}
                {created.warnings.map((warning) => (
                  <TakeBackWarning key={warning}>{warning}</TakeBackWarning>
                ))}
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
  const inputAssets = new Map(
    inputs.map((input) => [input.coin_id, input.asset]),
  );
  const outputCoinIds = new Set(
    inputs.flatMap((input) => input.outputs.map((output) => output.coin_id)),
  );

  const spendXch = (coinId: string, mojos: Amount | BigNumber) => {
    spent.push({
      badge: 'Chia',
      label: formatFungibleAmount({
        mojos: BigNumber(mojos),
        precision: xch.precision,
        ticker: xch.ticker,
      }),
      coinId,
      sort: 1,
    });
  };

  const addXch = (
    recipient: ReturnType<typeof outputRecipient>,
    mojos: BigNumber,
  ) => {
    const fungible = {
      mojos,
      precision: xch.precision,
      ticker: xch.ticker,
    };

    created.push({
      badge: 'Chia',
      label: formatFungibleAmount(fungible),
      assetKey: 'xch',
      fungible,
      ...recipient,
      sort: 1,
    });
  };

  // Tokens are made out of XCH, which isn't worth the same afterwards.
  const addXchForTokens = (output: TransactionOutput) => {
    const token = inputAssets.get(output.coin_id);
    if (token?.kind !== 'token' || !token.asset_id) return;

    const ticker = token.ticker || 'CAT';
    addXch(
      {
        coinId: output.coin_id,
        address: t`New ${ticker} tokens`,
        toSelf: false,
        warnings: [],
      },
      BigNumber(output.amount),
    );
  };

  // A singleton usually has 1 mojo. If it has more, that's XCH that goes wherever it does.
  const spendSingleton = (
    coin: Omit<SpentCoin, 'coinId'>,
    input: TransactionInput,
  ) => {
    spent.push({ ...coin, coinId: input.coin_id });

    const held = BigNumber(input.amount).minus(1);
    if (held.gt(0)) spendXch(input.coin_id, held);
  };

  // Only an odd amount is the singleton itself. Anything else it creates is XCH.
  const addSingletonOutput = (
    coin: Pick<CreatedCoin, 'badge' | 'label' | 'assetKey' | 'sort'>,
    output: TransactionOutput,
  ) => {
    const amount = BigNumber(output.amount);
    const isXch = amount.mod(2).eq(0);

    if (inputCoinIds.has(output.coin_id)) {
      if (isXch) addXchForTokens(output);
      return;
    }

    const recipient = outputRecipient(output);

    if (isXch) {
      if (!amount.isZero()) addXch(recipient, amount);
      return;
    }

    created.push({ ...coin, ...recipient });

    if (amount.gt(1)) addXch(recipient, amount.minus(1));
  };

  for (const input of inputs) {
    const isEphemeral = outputCoinIds.has(input.coin_id);

    if (input.asset && !input.asset.asset_id) {
      if (!isEphemeral) {
        spendXch(input.coin_id, input.amount);
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          addXchForTokens(output);
          continue;
        }

        addXch(outputRecipient(output), BigNumber(output.amount));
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
      const coin = {
        badge: t`Profile`,
        label: input.asset.name ?? t`Unnamed`,
        sort: 3,
      };
      const assetKey = `did:${input.asset.asset_id ?? input.coin_id}`;

      if (!isEphemeral) spendSingleton(coin, input);

      for (const output of input.outputs) {
        addSingletonOutput({ ...coin, assetKey }, output);
      }
    }

    if (input.asset?.kind === 'nft') {
      const coin = {
        badge: 'NFT',
        label: input.asset.name ?? t`Unknown`,
        sort: 4,
      };
      const assetKey = `nft:${input.asset.asset_id ?? input.coin_id}`;

      if (!isEphemeral) spendSingleton(coin, input);

      for (const output of input.outputs) {
        addSingletonOutput({ ...coin, assetKey }, output);
      }
    }

    if (input.asset?.kind === 'option') {
      const coin = {
        badge: 'Option',
        label: input.asset.name ?? t`Untitled`,
        sort: 5,
      };
      const assetKey = `option:${input.asset.asset_id ?? input.coin_id}`;

      if (!isEphemeral) spendSingleton(coin, input);

      for (const output of input.outputs) {
        addSingletonOutput({ ...coin, assetKey }, output);
      }
    }
  }

  const unguaranteed = summary.unguaranteed_payments ?? [];
  if (unguaranteed.length > 0) {
    // Whoever sends these could leave them out, so what they spend isn't listed.
    const payments = calculateTransaction(xch, {
      ...summary,
      inputs: unguaranteed,
      unguaranteed_payments: [],
    });
    const warning = t`This payment isn't guaranteed. You might not receive it, even after you sign.`;

    for (const payment of payments.created) {
      created.push({
        ...payment,
        toSelf: true,
        warnings: [warning, ...payment.warnings],
      });
    }
  }

  return { spent, created };
}

function outputRecipient(output: TransactionOutput) {
  const toSelf = !output.burning && output.receiving;
  const warnings: string[] = [];
  let address = output.address;

  if (output.burning) address = t`Permanently Burned`;
  else if (toSelf) address = t`You`;
  else if (output.purpose === 'trade') address = t`Whoever completes the trade`;
  else if (output.clawback) address = output.clawback.receiver_address;

  if (output.clawback) {
    const sender = output.clawback.sender_address;
    warnings.push(t`Until it's claimed, this can be taken back by ${sender}`);
  }

  if (output.is_recoverable) {
    warnings.push(
      t`Others can take over this profile, along with everything it holds.`,
    );
  }

  return { coinId: output.coin_id, address, toSelf, warnings };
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
  /** What others can still do with any of the coins. */
  warnings: string[];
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
    {
      coin: CreatedCoin;
      total?: FungibleAmount;
      recipients: Set<string>;
      warnings: Set<string>;
    }
  >();

  for (const coin of [...created].sort((a, b) => a.sort - b.sort)) {
    if (coin.toSelf) continue;

    const group = groups.get(coin.assetKey);

    if (!group) {
      groups.set(coin.assetKey, {
        coin,
        total: coin.fungible,
        recipients: new Set([coin.address]),
        warnings: new Set(coin.warnings),
      });
      continue;
    }

    group.recipients.add(coin.address);
    coin.warnings.forEach((warning) => group.warnings.add(warning));
    if (group.total && coin.fungible) {
      group.total = {
        ...group.total,
        mojos: group.total.mojos.plus(coin.fungible.mojos),
      };
    }
  }

  return [...groups].map(([key, { coin, total, recipients, warnings }]) => ({
    key,
    badge: coin.badge,
    total: total ? formatFungibleAmount(total) : coin.label,
    recipients: [...recipients],
    warnings: [...warnings],
  }));
}
