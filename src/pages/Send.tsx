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
import { PasteInput } from '@/components/PasteInput';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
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
import { useScannerOrClipboard } from '@/hooks/useScannerOrClipboard';
import { DeepLinkNotice } from '@/components/DeepLinkNotice';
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

  const [asset, setAsset] = useState<TokenRecord | null>(null);
  const [response, setResponse] = useState<TransactionResponse | null>(null);
  const [currentMemo, setCurrentMemo] = useState<Memo | undefined>(undefined);

  const [bulk, setBulk] = useState(false);

  const ticker = asset?.ticker || 'CAT';

  const updateToken = useCallback(
    () =>
      commands
        .getToken({ asset_id: assetId })
        .then((data) => setAsset(data.token))
        .catch(addError),
    [assetId, addError],
  );

  useEffect(() => {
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
      unlisten.then((u) => u());
    };
  }, [updateToken]);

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
      amount: positiveAmount(asset?.precision || 12).refine(
        (amount) =>
          asset
            ? BigNumber(amount).lte(
                toDecimal(asset.selectable_balance, asset.precision),
              )
            : true,
        'Amount exceeds spendable balance',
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
        // clawback is disabled, so it is only checked while enabled.
        .superRefine((value, ctx) => {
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

  // Prefill from the URL (e.g. deep links) once the asset is known, since the
  // amount's precision comes from it. Only once: the asset refreshes on every
  // sync event and must not overwrite the user's edits. The route remounts per
  // URL, so each link starts from a fresh form.
  const prefilled = useRef(false);
  useEffect(() => {
    const amountMojos = searchParams.get('amount');
    if (prefilled.current || (amountMojos && !asset)) return;
    prefilled.current = true;

    const address = searchParams.get('address');
    const feeMojos = searchParams.get('fee');
    const memos = searchParams.get('memos');

    // The page mounts empty, so an address already here was just scanned in
    // (on mobile the scanner returns before the asset loads) and wins
    if (address && !form.getValues('address')) {
      form.setValue('address', address);
    }
    if (amountMojos && asset) {
      form.setValue(
        'amount',
        fromMojos(amountMojos, asset.precision).toString(),
      );
    }
    if (feeMojos) {
      form.setValue(
        'fee',
        fromMojos(feeMojos, walletState.sync.unit.precision).toString(),
      );
    }
    if (memos) form.setValue('memo', memos);
  }, [searchParams, asset, walletState.sync.unit.precision, form]);

  const { handleScanOrPaste, handleScanImage } = useScannerOrClipboard(
    (scanResValue) => {
      form.setValue('address', scanResValue);
    },
  );

  const onSubmit = () => {
    const values = form.getValues();

    let memos: string[] = [];

    if (values.memo) {
      const memoBytes =
        values.memoMode === MemoMode.Hex
          ? fromHexStrict(values.memo)
          : utf8ToBytes(values.memo);

      memos = [toHex(memoBytes)];
    }

    setCurrentMemo(
      values.memo ? { mode: values.memoMode, value: values.memo } : undefined,
    );

    let clawback: number | null = null;

    if (values.clawbackEnabled && values.clawback) {
      try {
        clawback = futureExpirationTimestamp(values.clawback);
      } catch (error) {
        addError({ kind: 'invalid', reason: (error as Error).message });
        return;
      }
    }

    let result: Promise<TransactionResponse>;
    const address = values.address.trim();

    const amount = toMojos(values.amount.toString(), asset?.precision || 12);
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

    result.then((confirmation) => setResponse(confirmation)).catch(addError);
  };

  return (
    <>
      <Header title={t`Send ${ticker}`} back={() => navigate(-1)} />

      <Container className='max-w-xl'>
        <DeepLinkNotice className='mb-4' />
        {asset && (
          <Card className='mb-6'>
            <CardContent className='pt-6'>
              <div className='text-sm text-muted-foreground'>
                <Trans>Spendable Balance</Trans>
              </div>
              <div className='text-2xl font-medium mt-1'>
                <NumberFormat
                  value={fromMojos(asset.selectable_balance, asset.precision)}
                  minimumFractionDigits={0}
                  maximumFractionDigits={asset.precision}
                />{' '}
                {asset.ticker}
              </div>
            </CardContent>
          </Card>
        )}

        <div className='flex items-center gap-2 mb-4'>
          <Label htmlFor='bulk'>
            <Trans>Send in bulk (airdrop)</Trans>
          </Label>
          <Switch id='bulk' checked={bulk} onCheckedChange={setBulk} />
        </div>

        <Form {...form}>
          <form onSubmit={form.handleSubmit(onSubmit)} className='space-y-4'>
            <FormField
              control={form.control}
              name='address'
              render={({ field }) => (
                <FormItem>
                  <div className='flex items-center justify-between'>
                    <FormLabel>
                      <Trans>Address</Trans>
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
                            current ? `${current}\n${recipient}` : recipient,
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

            <div className='grid sm:grid-cols-2 gap-4'>
              <FormField
                control={form.control}
                name='amount'
                render={({ field }) => (
                  <FormItem>
                    <FormLabel>
                      <Trans>Amount</Trans>
                    </FormLabel>
                    <FormControl>
                      <TokenAmountInput
                        {...field}
                        ticker={asset?.ticker}
                        precision={
                          asset?.precision ?? (assetId === null ? 12 : 3)
                        }
                        className='pr-12'
                        wholeBalance={wholeBalance.active}
                        onWholeBalanceChange={wholeBalance.onWholeBalanceChange}
                        maxValue={
                          asset
                            ? BigNumber.max(
                                0,
                                fromMojos(
                                  asset.selectable_balance,
                                  asset.precision,
                                ).minus(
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
                    <FormMessage />
                  </FormItem>
                )}
              />

              <FormField
                control={form.control}
                name='fee'
                render={({ field }) => (
                  <FormItem>
                    <FormLabel>
                      <Trans>Network Fee</Trans>
                    </FormLabel>
                    <FormControl>
                      <div className='relative'>
                        <FeeAmountInput {...field} className='pr-12' />
                      </div>
                    </FormControl>
                    <FormMessage />
                  </FormItem>
                )}
              />

              <div className='sm:col-span-2'>
                <div className='flex items-center justify-between mb-2'>
                  <FormLabel>
                    <Trans>Memo (optional)</Trans>
                  </FormLabel>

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
                <div className='sm:col-span-2'>
                  <div className='flex flex-col gap-2'>
                    <div className='flex items-center gap-2'>
                      <Label htmlFor='clawbackEnabled'>
                        <Trans>Enable clawback</Trans>
                      </Label>
                      <Switch
                        id='clawbackEnabled'
                        checked={form.watch('clawbackEnabled')}
                        onCheckedChange={(checked) => {
                          form.setValue('clawbackEnabled', checked);
                          form.clearErrors('clawback');
                          if (checked) {
                            form.setValue('clawback', {
                              days: clawback?.days?.toString() ?? '0',
                              hours: clawback?.hours?.toString() ?? '0',
                              minutes: clawback?.minutes?.toString() ?? '0',
                            });
                          } else {
                            form.setValue('clawback', undefined);
                          }
                        }}
                      />
                    </div>

                    {form.watch('clawbackEnabled') && (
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
                </div>
              )}
            </div>

            <Button type='submit'>
              <Trans>Send {ticker}</Trans>
            </Button>
          </form>
        </Form>
      </Container>

      <ConfirmationDialog
        response={response}
        close={() => setResponse(null)}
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
