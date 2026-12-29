import ConfirmationDialog from '@/components/ConfirmationDialog';
import {
  HandleResolution,
  HandleResolutionList,
} from '@/components/HandleResolution';
import { WalletAddressPicker } from '@/components/WalletAddressPicker';
import {
  ContactPicker,
  RecipientContact,
} from '@/components/contacts/ContactPicker';
import { TokenConfirmation } from '@/components/confirmations/TokenConfirmation';
import Container from '@/components/Container';
import { ExpirationInput } from '@/components/ExpirationInput';
import Header from '@/components/Header';
import { NumberFormat } from '@/components/NumberFormat';
import {
  ActionBar,
  Column,
  Disclosure,
  Panel,
  SwitchRow,
} from '@/components/PageLayout';
import { PasteInput } from '@/components/PasteInput';
import { TokenSelector } from '@/components/selectors/TokenSelector';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Form,
  FormControl,
  FormField,
  FormItem,
  FormLabel,
  FormMessage,
} from '@/components/ui/form';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { FeeAmountInput, TokenAmountInput } from '@/components/ui/masked-input';
import { Switch } from '@/components/ui/switch';
import { Textarea } from '@/components/ui/textarea';
import { useDefaultClawback } from '@/hooks/useDefaultClawback';
import { useErrors } from '@/hooks/useErrors';
import { useFiatValue } from '@/hooks/useFiatValue';
import { useScannerOrClipboard } from '@/hooks/useScannerOrClipboard';
import { useWholeBalance } from '@/hooks/useWholeBalance';
import { expirationError, futureExpirationTimestamp } from '@/lib/expiration';
import { xchandlesEnabled } from '@/lib/features';
import { feeAmount, feeParams, isAutoFee } from '@/lib/fees';
import { positiveAmount } from '@/lib/formTypes';
import { validateRecipient, withHandleConfirmation } from '@/lib/handles';
import {
  fromHexStrict,
  fromMojos,
  isValidHexBytes,
  toDecimal,
  toHex,
  toMojos,
  utf8ToBytes,
} from '@/lib/utils';
import { useWalletState } from '@/state';
import { Memo, MemoMode } from '@/types/CoinMemo.ts';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import BigNumber from 'bignumber.js';
import { AlertCircleIcon } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate, useParams, useSearchParams } from 'react-router-dom';
import * as z from 'zod';
import {
  commands,
  events,
  TokenRecord,
  TransactionResponse,
} from '../bindings';

const emptyClawback = { days: '0', hours: '0', minutes: '0' };

export default function Send() {
  let { asset_id: assetId = null } = useParams();
  if (assetId === 'xch') assetId = null;

  // A recipient picked elsewhere, such as from the address book.
  const [searchParams] = useSearchParams();
  const initialRecipient = searchParams.get('to') ?? undefined;

  const { addError } = useErrors();
  const { clawback } = useDefaultClawback();

  const navigate = useNavigate();
  const walletState = useWalletState();

  const [loaded, setLoaded] = useState<{
    assetId: string | null;
    token: TokenRecord | null;
  } | null>(null);
  // Never the token that was picked before, whose balance and precision are different.
  const asset = loaded?.assetId === assetId ? loaded.token : null;
  const isMissing = loaded?.assetId === assetId && loaded.token === null;
  const reviewId = useRef(0);
  const [review, setReview] = useState<{
    response: TransactionResponse;
    currentMemo?: Memo;
    ticker: string;
  } | null>(null);
  const { currentMemo, ticker = 'CAT' } = review ?? {};

  const [bulk, setBulk] = useState(false);
  const [isMoreOpen, setIsMoreOpen] = useState(false);

  const invalidateReview = useCallback(() => {
    reviewId.current++;
  }, []);
  useEffect(() => {
    setReview(null);
    return invalidateReview;
  }, [assetId, invalidateReview]);

  useEffect(() => {
    let isCurrent = true;

    const updateToken = () =>
      commands
        .getToken({ asset_id: assetId })
        .then((data) => {
          if (isCurrent) setLoaded({ assetId, token: data.token });
        })
        .catch(addError);

    updateToken();

    const unlisten = events.syncEvent.listen((event) => {
      const type = event.payload.type;
      if (
        type === 'coin_state' ||
        type === 'puzzle_batch_synced' ||
        type === 'cat_info'
      ) {
        updateToken();
      }
    });

    return () => {
      isCurrent = false;
      unlisten.then((u) => u());
    };
  }, [assetId, addError]);

  const addressList = (value: string) => {
    if (bulk) {
      return value
        .trim()
        .split(/\s*,\s*|\s+/)
        .map((line) => line.trim())
        .filter(Boolean);
    } else {
      return [value.trim()];
    }
  };

  const formSchema = z
    .object({
      address: z
        .string()
        .refine(
          (address) =>
            Promise.all(
              addressList(address).map((address) =>
                validateRecipient(address).catch(addError),
              ),
            ).then((values) => values.every(Boolean)),
          xchandlesEnabled
            ? bulk
              ? t`Invalid addresses or handles`
              : t`Invalid address or handle`
            : bulk
              ? t`Invalid addresses`
              : t`Invalid address`,
        ),
      amount: positiveAmount(asset?.precision ?? 12).refine(
        (amount) =>
          asset
            ? BigNumber(amount).lte(
                toDecimal(asset.selectable_balance, asset.precision),
              )
            : true,
        t`Amount exceeds spendable balance`,
      ),
      fee: feeAmount(walletState.sync.unit.precision),
      memo: z.string().optional(),
      memoMode: z.nativeEnum(MemoMode),
      clawbackEnabled: z.boolean().optional(),
      clawback: z
        .object({
          days: z.string(),
          hours: z.string(),
          minutes: z.string(),
          timestamp: z.number().optional(),
        })
        // Checked on the field rather than the whole form so the error updates
        // even while other fields are invalid. The value is cleared when
        // clawback is disabled, so it is only checked while enabled. It's
        // kept but not used for a bulk send, which can't have one.
        .superRefine((value, ctx) => {
          if (bulk) return;
          const error = expirationError(value);
          if (error !== undefined) {
            ctx.addIssue({ code: z.ZodIssueCode.custom, message: error });
          }
        })
        .optional(),
    })
    .superRefine((values, ctx) => {
      if (
        values.memoMode === MemoMode.Hex &&
        values.memo &&
        !isValidHexBytes(values.memo)
      ) {
        ctx.addIssue({
          code: z.ZodIssueCode.custom,
          path: ['memo'],
          message: t`Memo must be valid hex bytes (even length, 0-9, a-f)`,
        });
      }
    });

  const form = useForm<z.infer<typeof formSchema>>({
    resolver: zodResolver(formSchema),
    defaultValues: {
      address: initialRecipient,
      memoMode: MemoMode.Text,
    },
  });
  // Pickers and the scanner update fields without firing a DOM change event.
  useEffect(
    () =>
      form.subscribe({
        formState: { values: true },
        callback: invalidateReview,
      }),
    [form, invalidateReview],
  );
  const memoMode = form.watch('memoMode') || MemoMode.Text;

  const setAmount = useCallback(
    (amount: string) =>
      form.setValue('amount', amount, { shouldValidate: amount !== '' }),
    [form],
  );

  // Only an XCH send to one recipient can be the whole balance, since that's the asset the
  // fee is paid in.
  const wholeBalance = useWholeBalance({
    asset,
    enabled: assetId === null && !bulk,
    setAmount,
  });

  const { handleScanOrPaste, handleScanImage } = useScannerOrClipboard(
    (scanResValue) => {
      form.setValue('address', scanResValue);
    },
  );

  const selectAsset = (selected: string | null) => {
    if (selected === assetId) return;

    invalidateReview();
    // An amount of one token means nothing for another.
    wholeBalance.reset();
    form.resetField('amount', { defaultValue: '' });
    navigate(`/wallet/send/${selected ?? 'xch'}`, { replace: true });
  };

  const setClawbackEnabled = (enabled: boolean) => {
    form.setValue('clawbackEnabled', enabled);
    form.clearErrors('clawback');
    form.setValue(
      'clawback',
      enabled
        ? {
            days: clawback?.days?.toString() ?? '0',
            hours: clawback?.hours?.toString() ?? '0',
            minutes: clawback?.minutes?.toString() ?? '0',
          }
        : undefined,
    );
  };

  const changeBulk = (enabled: boolean) => {
    invalidateReview();
    setBulk(enabled);
    form.clearErrors('clawback');
  };

  const onSubmit = (values: z.infer<typeof formSchema>, id: number) => {
    if (!asset || id !== reviewId.current) return;

    let memos: string[] = [];

    if (values.memo) {
      const memoBytes =
        values.memoMode === MemoMode.Hex
          ? fromHexStrict(values.memo)
          : utf8ToBytes(values.memo);

      memos = [toHex(memoBytes)];
    }

    const currentMemo = values.memo
      ? { mode: values.memoMode, value: values.memo }
      : undefined;

    let clawback: number | null = null;

    if (!bulk && values.clawbackEnabled && values.clawback) {
      try {
        clawback = futureExpirationTimestamp(values.clawback);
      } catch (error) {
        addError({ kind: 'invalid', reason: (error as Error).message });
        return;
      }
    }

    let result: Promise<TransactionResponse>;
    const address = values.address.trim();

    const amount = toMojos(values.amount.toString(), asset.precision);
    const fee = feeParams(values.fee, walletState.sync.unit.precision);

    if (!assetId) {
      if (bulk) {
        result = withHandleConfirmation(async (confirmed_handles) =>
          commands.bulkSendXch({
            addresses: [...new Set(addressList(values.address))],
            amount,
            ...(await fee),
            memos,
            confirmed_handles,
          }),
        );
      } else {
        result = withHandleConfirmation(async (confirmed_handles) =>
          commands.sendXch({
            address,
            // The whole balance is sent with the fee taken out of it, since the fee isn't
            // known until the transaction is built.
            amount: wholeBalance.mojos ?? amount,
            deduct_fee: wholeBalance.active,
            ...(await fee),
            memos,
            clawback,
            confirmed_handles,
          }),
        );
      }
    } else {
      if (bulk) {
        result = withHandleConfirmation(async (confirmed_handles) =>
          commands.bulkSendCat({
            asset_id: assetId ?? '',
            addresses: [...new Set(addressList(values.address))],
            amount,
            ...(await fee),
            memos,
            confirmed_handles,
          }),
        );
      } else {
        result = withHandleConfirmation(async (confirmed_handles) =>
          commands.sendCat({
            asset_id: assetId ?? '',
            address,
            amount,
            ...(await fee),
            memos,
            clawback,
            confirmed_handles,
          }),
        );
      }
    }

    result
      .then((response) => {
        if (id === reviewId.current) {
          setReview({ response, currentMemo, ticker: asset.ticker || 'CAT' });
        }
      })
      .catch((error) => {
        if (id === reviewId.current) addError(error);
      });
  };

  const spendable = asset
    ? fromMojos(asset.selectable_balance, asset.precision)
    : null;
  const assetTicker = asset?.ticker;
  const { memo, clawbackEnabled, amount: enteredAmount } = form.watch();

  const activeOptions = [
    memo ? t`memo` : null,
    clawbackEnabled && !bulk ? t`clawback` : null,
    bulk ? t`bulk send` : null,
  ]
    .filter((option) => option !== null)
    .join(', ');

  return (
    <>
      <Header title={<Trans>Send</Trans>} back={() => navigate(-1)} />

      <Container>
        <Form {...form}>
          <form
            onSubmit={(event) => {
              // Address validation can itself finish after another request.
              const id = ++reviewId.current;
              void form.handleSubmit(
                (values) => onSubmit(values, id),
                (errors) => {
                  if (errors.memo || errors.clawback) setIsMoreOpen(true);
                },
              )(event);
            }}
          >
            <Column>
              <Panel>
                <div className='space-y-2'>
                  <Label id='send-asset'>
                    <Trans>Asset</Trans>
                  </Label>
                  <div role='group' aria-labelledby='send-asset'>
                    <TokenSelector
                      value={assetId}
                      onChange={selectAsset}
                      includeXch
                    />
                  </div>
                  <p
                    className='text-sm text-muted-foreground'
                    aria-live='polite'
                  >
                    {spendable && (
                      <Trans>
                        <NumberFormat
                          value={spendable}
                          minimumFractionDigits={0}
                          maximumFractionDigits={asset?.precision}
                        />{' '}
                        {assetTicker} available
                      </Trans>
                    )}
                    {isMissing && (
                      <Trans>This wallet doesn&apos;t have that token.</Trans>
                    )}
                  </p>
                </div>

                <FormField
                  control={form.control}
                  name='address'
                  render={({ field }) => (
                    <FormItem>
                      <div className='flex items-center justify-between'>
                        <FormLabel>
                          <Trans>To</Trans>
                        </FormLabel>
                        <div className='flex items-center gap-1'>
                          <ContactPicker
                            onSelect={(recipient) => {
                              if (!bulk) {
                                form.setValue('address', recipient, {
                                  shouldValidate: true,
                                });
                                return;
                              }

                              // Bulk sends take one recipient per line.
                              const current = (field.value ?? '').trimEnd();
                              form.setValue(
                                'address',
                                current
                                  ? `${current}\n${recipient}`
                                  : recipient,
                                { shouldValidate: true },
                              );
                            }}
                          />
                          {!bulk && (
                            <WalletAddressPicker
                              onSelect={(address) =>
                                form.setValue('address', address)
                              }
                            />
                          )}
                        </div>
                      </div>
                      <FormControl>
                        {bulk ? (
                          <Textarea
                            autoCorrect='off'
                            autoCapitalize='off'
                            autoComplete='off'
                            placeholder={
                              xchandlesEnabled
                                ? t`Enter multiple distinct addresses or handles`
                                : t`Enter multiple distinct addresses`
                            }
                            {...field}
                          />
                        ) : (
                          <PasteInput
                            autoCorrect='off'
                            autoCapitalize='off'
                            autoComplete='off'
                            placeholder={
                              xchandlesEnabled
                                ? t`Enter address or @handle`
                                : t`Enter address`
                            }
                            onEndIconClick={handleScanOrPaste}
                            onScanImage={handleScanImage}
                            {...field}
                          />
                        )}
                      </FormControl>
                      {bulk ? (
                        <HandleResolutionList
                          values={addressList(field.value ?? '')}
                        />
                      ) : (
                        <>
                          <RecipientContact value={field.value ?? ''} />
                          <HandleResolution value={field.value ?? ''} />
                        </>
                      )}
                      <FormMessage />
                    </FormItem>
                  )}
                />

                <FormField
                  control={form.control}
                  name='amount'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        {bulk ? (
                          <Trans>Amount for Each Person</Trans>
                        ) : (
                          <Trans>Amount</Trans>
                        )}
                      </FormLabel>
                      <FormControl>
                        <TokenAmountInput
                          {...field}
                          ticker={asset?.ticker}
                          precision={
                            asset?.precision ?? (assetId === null ? 12 : 3)
                          }
                          className='h-12 pr-16 text-lg font-semibold md:text-lg'
                          maxButtonText
                          wholeBalance={wholeBalance.active}
                          onWholeBalanceChange={
                            wholeBalance.onWholeBalanceChange
                          }
                          maxValue={
                            spendable
                              ? BigNumber.max(
                                  0,
                                  spendable.minus(
                                    assetId === null &&
                                      !isAutoFee(form.watch('fee'))
                                      ? form.watch('fee') || 0
                                      : 0,
                                  ),
                                ).toString()
                              : undefined
                          }
                        />
                      </FormControl>
                      <AmountInFiat assetId={assetId} amount={enteredAmount} />
                      <FormMessage />
                    </FormItem>
                  )}
                />

                <div className='border-t pt-4'>
                  <FormField
                    control={form.control}
                    name='fee'
                    render={({ field }) => (
                      <FormItem>
                        <FormLabel>
                          <Trans>Network Fee</Trans>
                        </FormLabel>
                        <FormControl>
                          <FeeAmountInput {...field} />
                        </FormControl>
                        <FormMessage />
                      </FormItem>
                    )}
                  />
                </div>
              </Panel>

              <Disclosure
                open={isMoreOpen}
                onOpenChange={setIsMoreOpen}
                label={
                  activeOptions ? (
                    <Trans>More options, using: {activeOptions}</Trans>
                  ) : (
                    <Trans>More options: memo, clawback, bulk send</Trans>
                  )
                }
              >
                <div>
                  <div className='flex items-center justify-between mb-2'>
                    <Label htmlFor='memo'>
                      <Trans>Memo (optional)</Trans>
                    </Label>

                    <div className='flex items-center gap-2 text-sm'>
                      <Trans>Hex</Trans>

                      <Switch
                        aria-label={t`Hex memo`}
                        checked={memoMode === MemoMode.Hex}
                        onCheckedChange={(checked) => {
                          form.setValue(
                            'memoMode',
                            checked ? MemoMode.Hex : MemoMode.Text,
                            {
                              shouldValidate: true,
                            },
                          );
                        }}
                      />
                    </div>
                  </div>

                  <FormField
                    control={form.control}
                    name='memo'
                    render={({ field }) => (
                      <FormItem>
                        <FormControl>
                          <Input
                            id='memo'
                            autoCorrect='off'
                            autoCapitalize='off'
                            autoComplete='off'
                            placeholder={
                              memoMode === MemoMode.Hex
                                ? t`e.g. ff00ab`
                                : t`Enter memo`
                            }
                            {...field}
                          />
                        </FormControl>
                        <FormMessage />
                      </FormItem>
                    )}
                  />

                  <div className='text-sm text-muted-foreground mt-2'>
                    {memoMode === MemoMode.Hex ? (
                      <Trans>Hex bytes</Trans>
                    ) : (
                      <Trans>UTF-8 string</Trans>
                    )}
                  </div>
                </div>

                {!bulk && (
                  <div className='space-y-3'>
                    <SwitchRow
                      label={<Trans>Clawback</Trans>}
                      checked={clawbackEnabled ?? false}
                      onChange={setClawbackEnabled}
                    />

                    {clawbackEnabled && (
                      <div className='flex flex-col gap-4'>
                        <ExpirationInput
                          value={form.watch('clawback') ?? emptyClawback}
                          onChange={(value) =>
                            form.setValue('clawback', value, {
                              shouldValidate: !!form.formState.errors.clawback,
                            })
                          }
                          formatLabel={(date) => t`Clawback until ${date}`}
                          error={form.formState.errors.clawback?.message}
                        />

                        <Alert variant='warning'>
                          <AlertCircleIcon className='h-4 w-4' />
                          <AlertTitle>
                            <Trans>Experimental Feature</Trans>
                          </AlertTitle>
                          <AlertDescription>
                            <Trans>
                              Support for Clawback v2 is limited at this time.
                              Please make sure the recipient supports it before
                              submitting this transaction.
                            </Trans>
                          </AlertDescription>
                        </Alert>
                      </div>
                    )}
                  </div>
                )}

                <SwitchRow
                  label={<Trans>Send in Bulk (Airdrop)</Trans>}
                  checked={bulk}
                  onChange={changeBulk}
                />
              </Disclosure>

              <ActionBar>
                <Button type='submit' disabled={!asset}>
                  <Trans>Review</Trans>
                </Button>
              </ActionBar>
            </Column>
          </form>
        </Form>
      </Container>

      <ConfirmationDialog
        response={review?.response ?? null}
        close={() => setReview(null)}
        onConfirm={() => navigate(-1)}
        additionalData={
          currentMemo
            ? {
                title: t`Send ${ticker}`,
                content: (
                  <TokenConfirmation type='send' currentMemo={currentMemo} />
                ),
              }
            : undefined
        }
      />
    </>
  );
}

/** What the amount is worth, if it's a number and the token has a price. */
function AmountInFiat({
  assetId,
  amount,
}: {
  assetId: string | null;
  amount: string | undefined;
}) {
  const fiat = useFiatValue(assetId, amount);
  if (!fiat) return null;

  return (
    <p className='text-sm text-muted-foreground'>
      <Trans>
        About{' '}
        <NumberFormat
          value={fiat.value}
          style='currency'
          currency={fiat.currency}
        />
      </Trans>
    </p>
  );
}
