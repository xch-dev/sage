import { fromMojos } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import BigNumber from 'bignumber.js';
import {
  Asset,
  TransactionInput,
  TransactionOutput,
  TransactionSummary,
  Unit,
} from '@/bindings';
import { formatNumber } from '@/i18n';

export interface SpentCoin {
  sort: number;
  badge: string;
  label: string;
  coinId: string;
}

export interface CreatedCoin {
  sort: number;
  badge: string;
  label: string;
  coinId: string;
  address: string;
  asset: Asset;
  /** Whether the output comes back to this wallet (change, or a self-send). */
  toSelf: boolean;
  /** Whether it's worth nothing, and only there so that a recovery key can find the vault. */
  isMarker: boolean;
  /** Identifies the asset: XCH, a CAT's asset ID, or a singleton's ID. */
  assetKey: string;
  /** Raw amount and display unit, for fungible assets (XCH and CATs) only. */
  fungible?: FungibleAmount;
}

export interface FungibleAmount {
  mojos: BigNumber;
  precision: number;
  ticker: string;
}

export interface CalculatedTransaction {
  spent: SpentCoin[];
  created: CreatedCoin[];
  /**
   * Spent coins that Sage can't describe, so they aren't in the lists: XCH that isn't this
   * wallet's, or a kind it doesn't recognize. A coin that only links others isn't counted, such as
   * the launcher of a new NFT, since both the coins it comes from and goes to are accounted for.
   */
  unlistedCoins: number;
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

  const addXch = (
    amount: BigNumber,
    recipient: ReturnType<typeof outputRecipient>,
  ) => {
    const fungible = {
      mojos: amount,
      precision: xch.precision,
      ticker: xch.ticker,
    };

    created.push({
      badge: 'Chia',
      label: formatFungibleAmount(fungible),
      assetKey: 'xch',
      fungible,
      asset: xchAsset(xch),
      ...recipient,
      sort: 1,
    });
  };

  // Tokens are made out of XCH, which isn't worth the same afterwards.
  const addTokensMadeOf = (
    token: Asset | null | undefined,
    amount: BigNumber,
    coinId: string,
  ) => {
    if (token?.kind !== 'token' || !token.asset_id) return;

    const ticker = token.ticker || 'CAT';
    addXch(amount, {
      coinId,
      address: t`New ${ticker} tokens`,
      toSelf: false,
      isMarker: false,
    });
  };

  // A token's coins can also create more than they hold, out of XCH that other coins leave over.
  for (const [assetId, coins] of groupTokenInputs(inputs)) {
    const issued = coins
      .flatMap((coin) => coin.outputs)
      .reduce((total, output) => total.plus(output.amount), BigNumber(0))
      .minus(
        coins.reduce((total, coin) => total.plus(coin.amount), BigNumber(0)),
      );

    if (issued.gt(0)) {
      addTokensMadeOf(coins[0].asset, issued, `${assetId}-xch`);
    }
  }

  for (const input of inputs) {
    const isEphemeral = outputCoinIds.has(input.coin_id);

    if (input.asset && !input.asset.asset_id) {
      if (!isEphemeral) {
        spent.push({
          badge: 'Chia',
          label: formatFungibleAmount({
            mojos: BigNumber(input.amount),
            precision: xch.precision,
            ticker: xch.ticker,
          }),
          coinId: input.coin_id,
          sort: 1,
        });
      }

      for (const output of input.outputs) {
        if (inputCoinIds.has(output.coin_id)) {
          addTokensMadeOf(
            inputAssets.get(output.coin_id),
            BigNumber(output.amount),
            output.coin_id,
          );
          continue;
        }

        addXch(BigNumber(output.amount), outputRecipient(output));
      }
    }

    if (input.asset?.kind === 'token' && input.asset.asset_id) {
      const ticker = input.asset.ticker || 'CAT';

      if (!isEphemeral) {
        spent.push({
          badge: `CAT ${input.asset.name ?? input.asset.ticker ?? input.asset.asset_id}`,
          label: formatFungibleAmount({
            mojos: BigNumber(input.amount),
            precision: 3,
            ticker,
          }),
          coinId: input.coin_id,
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
          asset: input.asset,
          ...outputRecipient(output),
          sort: 2,
        });
      }
    }

    if (input.asset && input.asset.kind !== 'token') {
      const { badge, label, sort } = describeSingleton(input.asset);

      if (!isEphemeral) {
        spent.push({ badge, label, coinId: input.coin_id, sort });
      }

      for (const output of input.outputs) {
        const amount = BigNumber(output.amount);
        const isAsset = amount.mod(2).eq(1);

        if (inputCoinIds.has(output.coin_id)) {
          if (!isAsset) {
            addTokensMadeOf(
              inputAssets.get(output.coin_id),
              amount,
              output.coin_id,
            );
          }
          continue;
        }

        const recipient = outputRecipient(output);

        // Only the odd one is the asset itself. Its coin can make others, which are XCH.
        if (!isAsset) {
          addXch(amount, recipient);
          continue;
        }

        created.push({
          badge,
          label,
          assetKey: `${input.asset.kind}:${input.asset.asset_id ?? input.coin_id}`,
          asset: input.asset,
          ...recipient,
          sort,
        });

        // It can also hold more than it needs to, and whoever gets it can take that out.
        if (amount.gt(1)) {
          addXch(amount.minus(1), {
            ...recipient,
            coinId: `${recipient.coinId}-xch`,
          });
        }
      }
    }
  }

  return {
    spent: spent.sort((a, b) => a.sort - b.sort),
    created: created.sort((a, b) => a.sort - b.sort),
    unlistedCoins: inputs.filter(
      (input) =>
        input.asset === null &&
        !(
          outputCoinIds.has(input.coin_id) &&
          input.outputs.length > 0 &&
          input.outputs.every((output) => inputCoinIds.has(output.coin_id))
        ),
    ).length,
  };
}

function groupTokenInputs(inputs: TransactionInput[]) {
  const groups = new Map<string, TransactionInput[]>();

  for (const input of inputs) {
    if (input.asset?.kind !== 'token' || !input.asset.asset_id) continue;

    const group = groups.get(input.asset.asset_id);
    if (group) group.push(input);
    else groups.set(input.asset.asset_id, [input]);
  }

  return groups;
}

function describeSingleton({ kind, name }: Asset) {
  if (kind === 'did') {
    return { badge: t`Profile`, label: name ?? t`Unnamed`, sort: 3 };
  }

  return kind === 'nft'
    ? { badge: 'NFT', label: name ?? t`Unknown`, sort: 4 }
    : { badge: 'Option', label: name ?? t`Untitled`, sort: 5 };
}

function xchAsset({ ticker, precision }: Unit): Asset {
  return {
    asset_id: null,
    name: 'Chia',
    ticker,
    precision,
    icon_url: null,
    description: null,
    is_sensitive_content: false,
    is_visible: true,
    revocation_address: null,
    kind: 'token',
  };
}

function outputRecipient(output: TransactionOutput) {
  const toSelf = !output.burning && output.receiving;
  const isMarker = output.purpose === 'vault_marker';
  let address = output.address;

  if (output.burning) address = t`Permanently Burned`;
  else if (toSelf) address = t`You`;
  else if (isMarker) address = t`Lets your recovery key find this vault`;
  else if (output.purpose === 'trade') address = t`Whoever completes the trade`;

  return { coinId: output.coin_id, address, toSelf, isMarker };
}

export function formatFungibleAmount({
  mojos,
  precision,
  ticker,
}: FungibleAmount) {
  return `${formatNumber({
    value: fromMojos(mojos, precision),
    minimumFractionDigits: 0,
    maximumFractionDigits: precision,
  })} ${ticker}`;
}

export interface SentAssetGroup {
  key: string;
  badge: string;
  asset: Asset;
  /** The raw total, for fungible assets only. */
  fungible?: FungibleAmount;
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

  for (const coin of created) {
    if (coin.toSelf || coin.isMarker) continue;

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
    asset: coin.asset,
    fungible: total,
    total: total ? formatFungibleAmount(total) : coin.label,
    recipients: [...recipients],
  }));
}
