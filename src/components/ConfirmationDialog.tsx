import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { LoadingButton } from '@/components/ui/loading-button';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { useFeeRates } from '@/hooks/useFeeRates';
import { useWallet } from '@/contexts/WalletContext';
import { IDENTITY_SIGNATURE, stringifySpendBundle } from '@/lib/spendBundle';
import { fromMojos } from '@/lib/utils';
import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import BigNumber from 'bignumber.js';
import {
  AlertCircleIcon,
  ArrowUpIcon,
  ArrowUpRightIcon,
  AtSignIcon,
  BadgeMinus,
  BadgePlus,
  BoxIcon,
  BracesIcon,
  CheckCircleIcon,
  CopyCheckIcon,
  CopyIcon,
  ForwardIcon,
  InfoIcon,
  ListCollapseIcon,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import { toast } from 'react-toastify';
import { useIsMounted } from 'usehooks-ts';
import { commands, TakeOfferResponse, TransactionResponse } from '../bindings';
import { formatNumber } from '../i18n';
import { AddressLabels } from './AddressLabels';
import {
  calculateTransaction,
  groupSentAssets,
} from './AdvancedTransactionSummary';
import { CopyButton } from './CopyButton';
import { Alert, AlertDescription, AlertTitle } from './ui/alert';
import { ReadOnlyButton } from './ReadOnlyButton';
import { Badge } from './ui/badge';
import { Separator } from './ui/separator';
import { Tabs, TabsContent, TabsList, TabsTrigger } from './ui/tabs';
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip';
import { ReclaimedOffersAlert } from './ReclaimedOffersAlert';
import { UndeclaredFeeAlert } from './UndeclaredFeeAlert';

export interface ConfirmationDialogProps {
  response: TransactionResponse | TakeOfferResponse | null;
  close: () => void;
  onConfirm?: () => void;
  additionalData?: {
    title: string;
    content: React.ReactNode;
  };
  showRecipientDetails?: boolean;
  /** Offers the transaction is meant to end, which needn't be pointed out. */
  cancelledOfferIds?: string[];
}

export default function ConfirmationDialog({
  response,
  close,
  onConfirm,
  additionalData,
  showRecipientDetails = true,
  cancelledOfferIds,
}: ConfirmationDialogProps) {
  const isMounted = useIsMounted();
  const walletState = useWalletState();
  const ticker = walletState.sync.unit.ticker;

  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { isReadOnly, allowUnsigned } = useWallet();

  const isColdWalletUnsignedMode = isReadOnly && allowUnsigned;

  const [pending, setPending] = useState<'signing' | 'submitting' | null>(null);
  // Once dispatched, the wallet can no longer cancel the transaction.
  const submitting = pending === 'submitting';
  const [signature, setSignature] = useState<string | null>(null);
  const [jsonCopied, setJsonCopied] = useState(false);
  const [activeTab, setActiveTab] = useState<string>('summary');
  // Without the minimum, a low fee just isn't warned about.
  const minimumFeePerCost = useFeeRates()?.minimum_fee_per_cost ?? null;

  useEffect(() => {
    if (response !== null && 'spend_bundle' in response) {
      setSignature(response.spend_bundle.aggregated_signature);
    }
  }, [response]);

  useEffect(() => {
    if (response !== null && isColdWalletUnsignedMode) {
      setActiveTab('json');
    }
  }, [response, isColdWalletUnsignedMode]);

  const reset = () => {
    setPending(null);
    setSignature(null);
    close();
  };

  const { spent, created } = response
    ? calculateTransaction(walletState.sync.unit, response.summary)
    : { spent: [], created: [] };
  const fee = BigNumber(response?.summary.fee || 0);
  const handles = response?.summary.handles ?? [];
  const isHighFee = fee.isGreaterThan(1000_000_000); // Adjust threshold as needed
  const cost = response?.summary.cost ?? null;
  // The rate the fee pays for the transaction's cost, which is what decides whether the
  // mempool and farmers accept it.
  const feePerCost =
    cost !== null && cost > 0
      ? fee.dividedBy(cost).decimalPlaces(2, BigNumber.ROUND_DOWN)
      : null;
  const feeRateLabel = feePerCost?.toString();
  const minimumRateLabel = minimumFeePerCost?.toString();
  const isLowFee =
    feePerCost !== null &&
    minimumFeePerCost !== null &&
    feePerCost.isLessThan(minimumFeePerCost);

  const json =
    response === null
      ? 'null'
      : stringifySpendBundle(
          'coin_spends' in response
            ? {
                coin_spends: response.coin_spends,
                aggregated_signature: signature || IDENTITY_SIGNATURE,
              }
            : response.spend_bundle,
        );

  const copyJson = () => {
    writeText(json);
    setJsonCopied(true);
    setTimeout(() => setJsonCopied(false), 2000);
    toast.success(t`JSON copied to clipboard`);
  };

  const sentAssets = groupSentAssets(created);

  return (
    <Dialog open={!!response} onOpenChange={submitting ? undefined : reset}>
      <DialogContent
        closeDisabled={submitting}
        className='max-w-none w-full h-full md:max-w-[500px] md:h-[80vh] flex flex-col p-2.5 md:p-6 border-0 md:border rounded-none! md:rounded-lg'
      >
        <DialogHeader className='shrink-0 mt-12 sm:mt-0'>
          <DialogTitle className='text-xl font-semibold'>
            <Trans>Confirm Transaction</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Please review the transaction details before submitting.
            </Trans>
          </DialogDescription>
        </DialogHeader>

        <div className='flex-1 overflow-hidden flex flex-col'>
          <Tabs
            value={activeTab}
            onValueChange={setActiveTab}
            className='w-full h-full flex flex-col'
          >
            <div className='flex items-center justify-between mb-4 shrink-0'>
              <TabsList className='w-full inline-flex h-9 items-center justify-start rounded-lg bg-muted p-1 text-muted-foreground'>
                <TabsTrigger
                  value='summary'
                  className='flex-1 rounded-md px-3 py-1 text-sm font-medium'
                >
                  <div className='flex items-center justify-center'>
                    <InfoIcon className='h-4 w-4 mr-2' aria-hidden='true' />
                    <Trans>Summary</Trans>
                  </div>
                </TabsTrigger>

                <TabsTrigger
                  value='details'
                  className='flex-1 rounded-md px-3 py-1 text-sm font-medium'
                >
                  <div className='flex items-center justify-center'>
                    <ListCollapseIcon
                      className='h-4 w-4 mr-2'
                      aria-hidden='true'
                    />
                    <Trans>Details</Trans>
                  </div>
                </TabsTrigger>

                <TabsTrigger
                  value='json'
                  className='flex-1 rounded-md px-3 py-1 text-sm font-medium'
                >
                  <div className='flex items-center justify-center'>
                    <BracesIcon className='h-4 w-4 mr-2' aria-hidden='true' />
                    <Trans>JSON</Trans>
                  </div>
                </TabsTrigger>
              </TabsList>
            </div>

            <div className='flex-1 relative'>
              <TabsContent
                value='summary'
                className='absolute inset-0 overflow-auto border rounded-md p-4 bg-card'
              >
                {isHighFee && !fee.isZero() && (
                  <Alert variant='warning' className='mb-3'>
                    <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
                    <AlertTitle>
                      <Trans>High Transaction Fee</Trans>
                    </AlertTitle>
                    <AlertDescription>
                      <Trans>
                        Fee exceeds recommended maximum of 0.001 {ticker}
                      </Trans>
                    </AlertDescription>
                  </Alert>
                )}

                {isLowFee && (
                  <Alert variant='warning' className='mb-3'>
                    <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
                    <AlertTitle>
                      <Trans>Low Transaction Fee</Trans>
                    </AlertTitle>
                    <AlertDescription>
                      <Trans>
                        The fee pays {feeRateLabel} mojos per cost, below the
                        minimum of {minimumRateLabel}. The transaction may never
                        be confirmed.
                      </Trans>
                    </AlertDescription>
                  </Alert>
                )}

                {response && (
                  <UndeclaredFeeAlert
                    fee={response.summary.fee}
                    declaredFee={response.summary.declared_fee}
                    unit={walletState.sync.unit}
                    className='mb-3'
                  />
                )}

                {response && (
                  <ReclaimedOffersAlert
                    inputs={response.summary.inputs}
                    cancelledOfferIds={cancelledOfferIds}
                    className='mb-3'
                  />
                )}

                {additionalData && (
                  <div className='mb-4'>
                    <h3 className='text-sm font-medium mb-2 flex items-center'>
                      <InfoIcon className='h-4 w-4 mr-1' />
                      {additionalData.title}
                    </h3>
                    <div className='space-y-2'>
                      <div className='flex items-start gap-2 text-sm border border-border rounded-md p-2 bg-card/30'>
                        <div className='wrap-break-word whitespace-pre-wrap w-full'>
                          {additionalData.content}
                        </div>
                      </div>
                    </div>
                  </div>
                )}

                {handles.length > 0 && (
                  <div className='mb-4'>
                    <h3 className='text-sm font-medium mb-2 flex items-center'>
                      <AtSignIcon className='h-4 w-4 mr-1' aria-hidden='true' />
                      <Trans>Handles</Trans>
                    </h3>
                    <div className='space-y-2'>
                      {handles.map((handle) => (
                        <div
                          key={handle.handle}
                          className='rounded-md border p-2 text-sm space-y-1'
                        >
                          <div className='flex items-center gap-2'>
                            <span className='font-medium'>
                              @{handle.handle}
                            </span>
                            {handle.cached ? (
                              <Badge variant='outline'>
                                <Trans>Verified recently</Trans>
                              </Badge>
                            ) : (
                              <Badge variant='outline'>
                                <Trans>Verified</Trans>
                              </Badge>
                            )}
                          </div>
                          <div className='font-mono text-xs break-all'>
                            {handle.address}
                          </div>
                          <HandleUpdatedHeight height={handle.updated_height} />
                        </div>
                      ))}
                      <div className='text-xs text-muted-foreground'>
                        <Trans>
                          Handles are checked again before submitting. If any
                          resolve to a different address by then, nothing is
                          sent.
                        </Trans>
                      </div>
                    </div>
                  </div>
                )}

                {showRecipientDetails && (
                  <div>
                    <h3 className='text-sm font-medium mb-2 flex items-center'>
                      <ArrowUpIcon
                        className='h-4 w-4 mr-1'
                        aria-hidden='true'
                      />
                      <Trans>Sending</Trans>
                    </h3>
                    <div className='space-y-4'>
                      {sentAssets.map((group) => {
                        const groupLabel = group.total;
                        const recipientCount = group.recipients.length;
                        return (
                          <div
                            key={group.key}
                            className='flex flex-col gap-1.5 rounded-md border p-3'
                          >
                            <div className='flex items-center justify-between'>
                              <Badge className='max-w-[100px]'>
                                <span className='truncate'>{group.badge}</span>
                              </Badge>
                              <div className='flex items-center'>
                                <ArrowUpRightIcon
                                  className='h-4 w-4 mr-1 text-blue-500'
                                  aria-hidden='true'
                                />
                                <Trans>Total:</Trans>{' '}
                                <span className='font-medium text-foreground ml-1'>
                                  {group.total}
                                </span>
                              </div>
                            </div>

                            <Separator className='my-2' />

                            <div className='flex flex-col gap-2'>
                              <div className='text-sm font-medium text-muted-foreground flex items-center justify-between'>
                                <div className='flex items-center'>
                                  <Trans>To:</Trans>{' '}
                                  {group.recipients.length > 1 && (
                                    <span className='ml-1 text-xs px-1.5 py-0.5 rounded-full'>
                                      <Trans id='sending_to_recipients'>
                                        Sending <span>{groupLabel}</span> to{' '}
                                        <span>{recipientCount}</span> recipients
                                      </Trans>
                                    </span>
                                  )}
                                </div>
                              </div>

                              <div
                                className={
                                  group.recipients.length > 3
                                    ? 'max-h-[150px] overflow-y-auto pr-1'
                                    : ''
                                }
                              >
                                {group.recipients.map((address) => (
                                  <div
                                    key={address}
                                    className='flex items-center gap-1.5 min-w-0 w-full pl-2'
                                  >
                                    <ForwardIcon
                                      className='w-4 h-4 text-blue-500 shrink-0'
                                      aria-hidden='true'
                                    />
                                    <div className='text-sm truncate flex-1'>
                                      {address}
                                    </div>
                                    <AddressLabels address={address} compact />
                                    {address !== t`Permanently Burned` &&
                                      address !== t`You` &&
                                      address !== t`Change` && (
                                        <CopyButton
                                          value={address}
                                          className='h-4 w-4 shrink-0'
                                          onCopy={() =>
                                            toast.success(
                                              t`Address copied to clipboard`,
                                            )
                                          }
                                        />
                                      )}
                                  </div>
                                ))}
                              </div>
                            </div>
                          </div>
                        );
                      })}

                      {sentAssets.length === 0 && (
                        <div className='text-sm text-muted-foreground p-3 border rounded-md'>
                          <Trans>
                            No assets being sent to external recipients.
                          </Trans>
                        </div>
                      )}
                    </div>
                  </div>
                )}
              </TabsContent>

              <TabsContent
                value='details'
                className='absolute inset-0 overflow-auto border rounded-md p-4 bg-card'
              >
                <div className='flex flex-col gap-4'>
                  <div>
                    <h3 className='text-sm font-semibold mb-2 flex items-center'>
                      <BadgeMinus className='h-4 w-4 mr-1' aria-hidden='true' />
                      <Trans>Spent Coins</Trans>
                    </h3>
                    <div className='space-y-2'>
                      {spent.length === 0 ? (
                        <div className='text-sm text-muted-foreground p-3 border rounded-md'>
                          <Trans>No coins being spent.</Trans>
                        </div>
                      ) : (
                        spent
                          .sort((a, b) => a.sort - b.sort)
                          .map((item) => (
                            <div
                              key={item.coinId}
                              className='flex flex-col gap-1.5 rounded-md border p-2'
                            >
                              <div className='flex items-center justify-between'>
                                <Badge className='shrink-0'>{item.badge}</Badge>
                                <div className='font-medium'>{item.label}</div>
                              </div>
                              <div className='flex items-center gap-1.5'>
                                <BoxIcon className='w-4 h-4 shrink-0 text-muted-foreground' />
                                <div className='text-xs text-muted-foreground truncate font-mono flex-1'>
                                  {item.coinId.slice(0, 6) +
                                    '...' +
                                    item.coinId.slice(-6)}
                                </div>
                                <CopyButton
                                  value={item.coinId}
                                  className='h-4 w-4 shrink-0'
                                  onCopy={() =>
                                    toast.success(
                                      t`Coin ID copied to clipboard`,
                                    )
                                  }
                                />
                              </div>
                            </div>
                          ))
                      )}
                    </div>
                  </div>

                  <div>
                    <h3 className='text-sm font-semibold mb-2 flex items-center'>
                      <BadgePlus className='h-4 w-4 mr-1' aria-hidden='true' />
                      <Trans>Transaction Output</Trans>
                    </h3>
                    <div className='space-y-2'>
                      {!fee.isZero() && (
                        <div className='flex flex-col gap-1.5 rounded-md border p-2'>
                          <div className='flex items-center justify-between'>
                            <Badge
                              variant='outline'
                              className='bg-amber-100 dark:bg-amber-950 border-amber-200 dark:border-amber-800 text-amber-800 dark:text-amber-300'
                            >
                              <Trans>Fee</Trans>
                            </Badge>
                            <span className='text-sm font-medium'>
                              {formatNumber({
                                value: fromMojos(
                                  fee,
                                  walletState.sync.unit.precision,
                                ),
                                minimumFractionDigits: 0,
                                maximumFractionDigits:
                                  walletState.sync.unit.precision,
                              })}{' '}
                              {ticker}
                            </span>
                          </div>
                        </div>
                      )}

                      {created
                        .sort((a, b) => a.sort - b.sort)
                        .map((item) => (
                          <div
                            key={item.label}
                            className='flex flex-col gap-1.5 rounded-md border p-2'
                          >
                            <div className='flex items-center justify-between'>
                              <Badge className='shrink-0'>{item.badge}</Badge>
                              <div className='font-medium'>{item.label}</div>
                            </div>
                            <div className='flex items-center gap-1.5'>
                              <ForwardIcon
                                className='w-4 h-4 shrink-0 text-blue-500'
                                aria-hidden='true'
                              />
                              <div className='text-sm truncate flex-1'>
                                {item.address}
                              </div>
                              <AddressLabels address={item.address} compact />
                              {item.address !== t`Permanently Burned` &&
                                item.address !== t`You` &&
                                item.address !== t`Change` && (
                                  <CopyButton
                                    value={item.address}
                                    className='h-4 w-4 shrink-0'
                                    onCopy={() =>
                                      toast.success(
                                        t`Address copied to clipboard`,
                                      )
                                    }
                                  />
                                )}
                            </div>
                          </div>
                        ))}
                    </div>
                  </div>
                </div>
              </TabsContent>

              <TabsContent
                value='json'
                className='absolute inset-0 overflow-auto border rounded-md p-4 bg-card'
              >
                <Alert variant='warning'>
                  <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
                  <AlertTitle>
                    <Trans>Advanced Feature</Trans>
                  </AlertTitle>
                  <AlertDescription>
                    <Trans>
                      This is the raw JSON spend bundle for this transaction. If
                      you sign it, the transaction can be submitted to the
                      mempool externally.
                    </Trans>
                  </AlertDescription>
                </Alert>

                <div className='flex items-center gap-2 mt-4'>
                  <ReadOnlyButton
                    size='sm'
                    onClick={async () => {
                      if ((await promptIfEnabled()) && isMounted()) {
                        commands
                          .signCoinSpends({
                            coin_spends:
                              response === null
                                ? []
                                : 'coin_spends' in response
                                  ? response.coin_spends
                                  : response.spend_bundle.coin_spends,
                          })
                          .then((data) => {
                            if (!isMounted()) return;
                            setSignature(
                              data.spend_bundle.aggregated_signature,
                            );
                            toast.success(t`Transaction signed successfully`);
                          })
                          .catch(addError);
                      }
                    }}
                    disabled={!!pending || !!signature || isReadOnly}
                  >
                    {signature ? (
                      <>
                        <CheckCircleIcon
                          className='h-4 w-4 mr-1'
                          aria-hidden='true'
                        />
                        <Trans>Signed</Trans>
                      </>
                    ) : (
                      <Trans>Sign Transaction</Trans>
                    )}
                  </ReadOnlyButton>

                  <Button
                    variant='outline'
                    size='sm'
                    onClick={copyJson}
                    className='flex items-center gap-1'
                  >
                    {jsonCopied ? (
                      <>
                        <CopyCheckIcon
                          className='h-4 w-4 text-emerald-500'
                          aria-hidden='true'
                        />
                        <Trans>Copied</Trans>
                      </>
                    ) : (
                      <>
                        <CopyIcon className='h-4 w-4' aria-hidden='true' />
                        <Trans>Copy JSON</Trans>
                      </>
                    )}
                  </Button>
                </div>

                <div className='relative p-3 mt-4 break-all rounded-md bg-muted/50 text-foreground whitespace-pre-wrap text-xs font-mono'>
                  {json}
                </div>
              </TabsContent>
            </div>
          </Tabs>
        </div>

        <div className='grid grid-cols-1 gap-4 mb-2'>
          <div className='flex items-center justify-between text-sm text-muted-foreground px-2'>
            <span>
              <Trans>Transaction Fee</Trans>
            </span>
            <span className='text-right'>
              {fee.isZero() ? (
                '-'
              ) : (
                <>
                  {formatNumber({
                    value: fromMojos(fee, walletState.sync.unit.precision),
                    minimumFractionDigits: 0,
                    maximumFractionDigits: walletState.sync.unit.precision,
                  })}{' '}
                  {ticker}
                </>
              )}
              {feePerCost !== null && !fee.isZero() && (
                <span className='block text-xs'>
                  <Trans>{feeRateLabel} mojos per cost</Trans>
                </span>
              )}
            </span>
          </div>
        </div>

        <DialogFooter className='pt-4 shrink-0 border-t mt-auto mb-6 sm:mb-0 mr-4 sm:mr-0'>
          <Button variant='ghost' disabled={submitting} onClick={reset}>
            <Trans>Cancel</Trans>
          </Button>
          {isColdWalletUnsignedMode ? (
            <Tooltip>
              <TooltipTrigger asChild>
                <span className='inline-flex cursor-not-allowed'>
                  <LoadingButton
                    disabled
                    loading={false}
                    loadingText=''
                    className='pointer-events-none'
                  >
                    <Trans>Submit</Trans>
                  </LoadingButton>
                </span>
              </TooltipTrigger>
              <TooltipContent>
                <Trans>
                  Cold wallets cannot sign transactions. Copy the JSON and sign
                  externally.
                </Trans>
              </TooltipContent>
            </Tooltip>
          ) : (
            <LoadingButton
              loading={pending !== null}
              loadingText={t`Submitting`}
              onClick={() => {
                setPending('signing');

                (async () => {
                  let finalSignature: string | null = signature;

                  if (
                    !finalSignature &&
                    response !== null &&
                    'coin_spends' in response
                  ) {
                    if (!(await promptIfEnabled()) || !isMounted()) return;

                    const data = await commands
                      .signCoinSpends({
                        coin_spends: response.coin_spends,
                      })
                      .catch(addError);

                    if (!isMounted()) return;
                    if (!data) return reset();

                    finalSignature = data.spend_bundle.aggregated_signature;
                  }

                  setPending('submitting');
                  const data = await commands
                    .submitTransaction({
                      spend_bundle: {
                        coin_spends:
                          response === null
                            ? []
                            : 'coin_spends' in response
                              ? response.coin_spends
                              : response.spend_bundle.coin_spends,
                        aggregated_signature: finalSignature ?? '',
                      },
                    })
                    .catch(addError);

                  // Once sent, report success even if the user left the dialog.
                  if (data)
                    toast.success(t`Transaction submitted successfully`);
                  if (!isMounted()) return;
                  if (!data) return reset();

                  onConfirm?.();
                  reset();
                })().finally(() => setPending(null));
              }}
            >
              <Trans>Submit</Trans>
            </LoadingButton>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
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
