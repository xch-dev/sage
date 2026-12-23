import {
  commands,
  events,
  OfferRecord,
  ReservedCoin,
  TransactionResponse,
} from '@/bindings';
import { AssetIcon } from '@/components/AssetIcon';
import ConfirmationDialog from '@/components/ConfirmationDialog';
import { CancelOfferDialog } from '@/components/dialogs/CancelOfferDialog';
import { Panel } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { feeParams, feeWithinBalance } from '@/lib/fees';
import { fetchOfferRecords } from '@/lib/offers';
import { canCancelOffer } from '@/lib/partialOffers';
import { formatFungibleAmount } from '@/lib/transactionSummary';
import { useWalletState } from '@/state';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { useCallback, useEffect, useState } from 'react';
import { useForm } from 'react-hook-form';
import { z } from 'zod';

/** Coins that were set aside for the same offer. */
interface ReservedGroup {
  offerId: string | null;
  coins: ReservedCoin[];
}

/** Whether what's done with the offer itself doesn't give its coins back. */
function isLeftOver(coin: ReservedCoin, offers: Map<string, OfferRecord>) {
  const offer = coin.offer_id === null ? null : offers.get(coin.offer_id);
  return !offer || (offer.status !== 'pending' && !canCancelOffer(offer));
}

/** The coins that the open vault set aside for offers which are over, or which this wallet doesn't
 *  have. Otherwise they'd be missing from the balance without anything to explain it. */
export function ReservedCoins() {
  const { isVault, isTransactionDisabled } = useWallet();
  const { addError } = useErrors();
  const [groups, setGroups] = useState<ReservedGroup[]>([]);
  const [taking, setTaking] = useState<ReservedGroup | null>(null);

  const refresh = useCallback(async () => {
    try {
      const { coins } = await commands.getReservedCoins({});
      const offerIds = [...new Set(coins.flatMap((c) => c.offer_id ?? []))];
      const offers = new Map(
        (await fetchOfferRecords(offerIds, addError)).map((offer) => [
          offer.offer_id,
          offer,
        ]),
      );

      const groups = new Map<string, ReservedGroup>();
      for (const coin of coins.filter((coin) => isLeftOver(coin, offers))) {
        // It isn't known which of the others belong together.
        const key = coin.offer_id ?? coin.coin_id;
        const group = groups.get(key) ?? { offerId: coin.offer_id, coins: [] };
        group.coins.push(coin);
        groups.set(key, group);
      }
      setGroups([...groups.values()]);
    } catch (error) {
      addError(toCustomError(error));
    }
  }, [addError]);

  useEffect(() => {
    if (!isVault) return;
    void refresh();

    const unlisten = events.syncEvent.listen((event) => {
      if (event.payload.type === 'coin_state') void refresh();
    });

    return () => {
      unlisten.then((stop) => stop());
    };
  }, [isVault, refresh]);

  if (!isVault || groups.length === 0) return null;

  return (
    <div className='mt-4'>
      <Panel title={<Trans>Set aside for other offers</Trans>}>
        <p className='text-sm text-muted-foreground'>
          <Trans>
            These still belong to your vault, but aren&apos;t in its balance.
          </Trans>
        </p>
        <ul className='divide-y'>
          {groups.map((group) => (
            <li
              key={group.coins[0].coin_id}
              className='flex flex-wrap items-center justify-between gap-3 py-3 first:pt-0 last:pb-0'
            >
              <div className='min-w-0 flex-1 basis-48 space-y-1'>
                {group.coins.map((coin) => (
                  <ReservedAsset key={coin.coin_id} coin={coin} />
                ))}
                <p className='text-sm text-muted-foreground'>
                  {group.offerId === null ? (
                    <Trans>
                      This wallet doesn&apos;t have the offer, but somebody else
                      may still be able to take it.
                    </Trans>
                  ) : (
                    <Trans>The offer is over.</Trans>
                  )}
                </p>
              </div>
              <Button
                variant='outline'
                size='sm'
                disabled={isTransactionDisabled}
                onClick={() => setTaking(group)}
              >
                <Trans>Take back</Trans>
              </Button>
            </li>
          ))}
        </ul>
      </Panel>
      {taking && (
        <TakeBackFlow
          coins={taking.coins}
          onClose={() => setTaking(null)}
          onDone={refresh}
        />
      )}
    </div>
  );
}

function ReservedAsset({ coin }: { coin: ReservedCoin }) {
  const { unit } = useWalletState().sync;
  const { asset, amount } = coin;
  const label =
    asset.kind === 'token'
      ? formatFungibleAmount({
          mojos: BigNumber(amount),
          precision: asset.asset_id === null ? unit.precision : asset.precision,
          ticker:
            asset.asset_id === null
              ? unit.ticker
              : (asset.ticker ?? asset.name ?? t`Unknown token`),
        })
      : (asset.name ?? t`Unnamed`);

  return (
    <div className='flex items-center gap-2 text-sm font-medium'>
      <AssetIcon asset={asset} size='sm' />
      <span className='min-w-0 wrap-anywhere'>{label}</span>
    </div>
  );
}

/** Asks for the fee, and then to confirm the transaction. */
function TakeBackFlow({
  coins,
  onClose,
  onDone,
}: {
  coins: ReservedCoin[];
  onClose: () => void;
  onDone: () => void;
}) {
  const { unit, selectable_balance: balance } = useWalletState().sync;
  const { addError } = useErrors();
  const [response, setResponse] = useState<TransactionResponse | null>(null);
  const [pending, setPending] = useState(false);

  const schema = z.object({ fee: feeWithinBalance(unit.precision, balance) });
  const form = useForm<z.infer<typeof schema>>({
    resolver: zodResolver(schema),
  });

  const submit = async ({ fee }: z.infer<typeof schema>) => {
    setPending(true);

    try {
      setResponse(
        await commands.takeBackReservedCoins({
          coin_ids: coins.map((coin) => coin.coin_id),
          ...(await feeParams(fee, unit.precision)),
        }),
      );
    } catch (error) {
      addError(toCustomError(error));
      onClose();
    } finally {
      setPending(false);
    }
  };

  return (
    <>
      <CancelOfferDialog
        open={response === null}
        onOpenChange={(open) => !open && !pending && onClose()}
        form={form}
        onSubmit={submit}
        title={<Trans>Take these back?</Trans>}
        description={
          <Trans>
            They return to the vault&apos;s balance with a transaction. After
            that, nobody can take the offer anymore.
          </Trans>
        }
        pending={pending}
      />
      <ConfirmationDialog
        response={response}
        showRecipientDetails={false}
        close={onClose}
        onConfirm={onDone}
        additionalData={{
          title: t`Take Back Reserved Coins`,
          content: (
            <div className='space-y-1 rounded-lg border p-4'>
              {coins.map((coin) => (
                <ReservedAsset key={coin.coin_id} coin={coin} />
              ))}
            </div>
          ),
        }}
      />
    </>
  );
}
