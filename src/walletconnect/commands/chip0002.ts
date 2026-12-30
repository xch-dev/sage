import { CoinSpendJson, commands } from '@/bindings';
import { Params } from '../commands';
import { HandlerContext } from '../handler';
import { PUBLIC_KEYS_PAGE_SIZE } from '../limits';

export async function handleChainId() {
  const data = await commands.getNetwork({});
  return data.network.network_id || data.network.name;
}

export async function handleConnect() {
  // This command is only supported for compatibility with the CHIP-0002 spec.
  // It does not need to do anything.
  return true;
}

export async function handleGetPublicKeys(
  params: Params<'chip0002_getPublicKeys'>,
) {
  const data = await commands.getDerivations({
    limit: params?.limit ?? PUBLIC_KEYS_PAGE_SIZE,
    offset: params?.offset ?? 0,
    hardened: params?.hardened ?? false,
  });

  return data.derivations.flatMap(({ public_key }) => public_key ?? []);
}

export async function handleFilterUnlockedCoins(
  params: Params<'chip0002_filterUnlockedCoins'>,
) {
  const data = await commands.filterUnlockedCoins({
    coin_ids: params.coinNames,
  });

  return data;
}

export async function handleGetAssetCoins(
  params: Params<'chip0002_getAssetCoins'>,
) {
  const data = await commands.getAssetCoins(params);

  return data;
}

export async function handleGetAssetBalance(
  params: Params<'chip0002_getAssetBalance'>,
) {
  const data = await commands.getAssetBalance(params);

  return {
    confirmed: data.confirmed.toString(),
    spendable: data.spendable.toString(),
    spendableCoinCount: data.spendableCoinCount,
  };
}

/** The coin spends that a site wants signed, the way that the backend takes them. */
export function signedCoinSpends(
  params: Pick<Params<'chip0002_signCoinSpends'>, 'coinSpends'>,
): CoinSpendJson[] {
  return params.coinSpends.map((coinSpend) => ({
    coin: {
      parent_coin_info: coinSpend.coin.parent_coin_info,
      puzzle_hash: coinSpend.coin.puzzle_hash,
      amount: coinSpend.coin.amount.toString(),
    },
    puzzle_reveal: coinSpend.puzzle_reveal,
    solution: coinSpend.solution,
  }));
}

export async function handleSignCoinSpends(
  params: Params<'chip0002_signCoinSpends'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  const data = await commands.signCoinSpends({
    coin_spends: signedCoinSpends(params),
    partial: params.partialSign,
    auto_submit: false,
  });

  return data.spend_bundle.aggregated_signature;
}

export async function handleSignMessage(
  params: Params<'chip0002_signMessage'>,
  context: HandlerContext,
) {
  if (!(await context.promptIfEnabled())) {
    throw new Error('Authentication failed');
  }

  const data = await commands.signMessageWithPublicKey(params);

  return data.signature;
}

export async function handleSendTransaction(
  params: Params<'chip0002_sendTransaction'>,
) {
  return await commands.sendTransactionImmediately({
    spend_bundle: params.spendBundle,
  });
}
