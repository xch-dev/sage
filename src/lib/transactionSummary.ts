import { fromMojos } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import BigNumber from 'bignumber.js';
import {
  Amount,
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
  /** Whether it's a CAT that its issuer can take back. */
  isRevocable?: boolean;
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
  /** What others can still do with the output. */
  warnings: string[];
  /** Identifies the asset: XCH, a CAT's asset ID, or a singleton's ID. */
  assetKey: string;
  /** Whether it's a CAT that its issuer can take back. */
  isRevocable?: boolean;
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
  /**
   * What's spent without all of it being shown as going somewhere. XCH isn't in here, since that's
   * a part of the fee.
   */
  unaccounted: string[];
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
      label: formatFungibleAmount({ ...xch, mojos: BigNumber(mojos) }),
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
      asset: xchAsset(xch),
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

  for (const input of inputs) {
    const isEphemeral = outputCoinIds.has(input.coin_id);

    if (input.asset && !input.asset.asset_id) {
      if (!isEphemeral) spendXch(input.coin_id, input.amount);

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
          label: formatFungibleAmount({
            mojos: BigNumber(input.amount),
            precision: 3,
            ticker,
          }),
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
          asset: input.asset,
          isRevocable,
          ...outputRecipient(output),
          sort: 2,
        });
      }
    }

    if (input.asset && input.asset.kind !== 'token') {
      const singleton = describeSingleton(input.asset);

      if (!isEphemeral) {
        spent.push({ ...singleton, coinId: input.coin_id });

        // It usually has 1 mojo. If it has more, that's XCH that goes wherever it does.
        const held = BigNumber(input.amount).minus(1);
        if (held.gt(0)) spendXch(input.coin_id, held);
      }

      for (const output of input.outputs) {
        const amount = BigNumber(output.amount);
        // Only an odd amount is the singleton itself. Anything else it creates is XCH.
        const isXch = amount.mod(2).eq(0);

        if (inputCoinIds.has(output.coin_id)) {
          if (isXch) addXchForTokens(output);
          continue;
        }

        const recipient = outputRecipient(output);

        if (isXch) {
          if (!amount.isZero()) addXch(recipient, amount);
          continue;
        }

        created.push({
          ...singleton,
          assetKey: singletonKey(input),
          asset: input.asset,
          ...recipient,
        });

        if (amount.gt(1)) addXch(recipient, amount.minus(1));
      }
    }
  }

  const unaccounted = findUnaccounted(inputs, inputCoinIds, outputCoinIds);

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
    unaccounted,
  };
}

/** The names of what's spent without the outputs having all of it, apart from XCH. */
function findUnaccounted(
  inputs: TransactionInput[],
  inputCoinIds: Set<string>,
  outputCoinIds: Set<string>,
): string[] {
  const left = new Map<string, { name: string; amount: BigNumber }>();

  for (const input of inputs) {
    if (!input.asset?.asset_id) continue;

    const isToken = input.asset.kind === 'token';
    const key = isToken ? `cat:${input.asset.asset_id}` : singletonKey(input);
    const name = isToken
      ? input.asset.ticker || input.asset.name || input.asset.asset_id
      : describeSingleton(input.asset).label;
    // A singleton is all or nothing, no matter how much XCH it has.
    const amountOf = ({ amount }: { amount: Amount }) =>
      isToken ? BigNumber(amount) : BigNumber(amount).mod(2);

    let { amount } = left.get(key) ?? { amount: BigNumber(0) };
    if (!outputCoinIds.has(input.coin_id))
      amount = amount.plus(amountOf(input));

    for (const output of input.outputs) {
      if (!inputCoinIds.has(output.coin_id)) {
        amount = amount.minus(amountOf(output));
      }
    }

    left.set(key, { name, amount });
  }

  return [...left.values()]
    .filter(({ amount }) => amount.gt(0))
    .map(({ name }) => name);
}

function singletonKey({ asset, coin_id }: TransactionInput) {
  return `${asset?.kind}:${asset?.asset_id ?? coin_id}`;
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

  for (const coin of created) {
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
    asset: coin.asset,
    fungible: total,
    total: total ? formatFungibleAmount(total) : coin.label,
    recipients: [...recipients],
    warnings: [...warnings],
  }));
}
