import ConfirmationDialog from '@/components/ConfirmationDialog';
import { TokenConfirmation } from '@/components/confirmations/TokenConfirmation';
import Header from '@/components/Header';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { LoadingButton } from '@/components/ui/loading-button';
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
import { useWallet } from '@/contexts/WalletContext';
import { feeAmount, feeParams } from '@/lib/fees';
import { positiveAmount } from '@/lib/formTypes';
import { toMojos } from '@/lib/utils';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { TriangleAlertIcon } from 'lucide-react';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate } from 'react-router-dom';
import { useIsMounted } from 'usehooks-ts';
import * as z from 'zod';
import { commands, TransactionResponse } from '../bindings';
import Container from '../components/Container';
import { useWalletState } from '../state';

export default function IssueToken() {
  const isMounted = useIsMounted();
  const navigate = useNavigate();
  const { unit, selectable_balance } = useWalletState().sync;
  const { ticker, precision } = unit;
  const { isTransactionDisabled } = useWallet();

  const formSchema = z.object({
    name: z
      .string()
      .trim()
      .min(1, t`Name is required`),
    ticker: z
      .string()
      .trim()
      .min(1, t`Ticker is required`),
    amount: positiveAmount(3),
    fee: feeAmount(precision),
    revocable: z.boolean(),
    multiIssuance: z.boolean(),
  });

  type Values = z.infer<typeof formSchema>;
  const [prepared, setPrepared] = useState<{
    response: TransactionResponse;
    values: Values;
  } | null>(null);
  const form = useForm<Values>({
    resolver: zodResolver(formSchema),
    defaultValues: {
      name: '',
      ticker: '',
      amount: '',
      revocable: false,
      multiIssuance: false,
    },
  });

  const { isSubmitting, errors } = form.formState;

  const onSubmit = async (values: Values) => {
    if (isTransactionDisabled || isSubmitting || prepared) return;

    try {
      const fees = await feeParams(values.fee, precision);
      if (!isMounted()) return;
      const transaction = await commands.issueCat({
        name: values.name,
        ticker: values.ticker,
        amount: toMojos(values.amount, 3),
        revocable: values.revocable,
        multi_issuance: values.multiIssuance,
        auto_submit: false,
        ...fees,
      });
      setPrepared({ response: transaction, values });
    } catch (error) {
      const { kind, reason } = (error ?? {}) as {
        kind?: string;
        reason?: string;
      };
      form.setError('root', {
        message:
          kind === 'unauthorized'
            ? t`Reopen your wallet and try again.`
            : (typeof reason === 'string' && reason.trim()) ||
              t`Could not prepare the transaction. Check your connection and try again.`,
      });
    }
  };

  return (
    <>
      <Header title={t`Issue Token`} />

      <Container className='max-w-xl'>
        <Form {...form}>
          <form onSubmit={form.handleSubmit(onSubmit)}>
            <fieldset
              disabled={isSubmitting || isTransactionDisabled || !!prepared}
              className='min-w-0 space-y-4'
            >
              <div className='grid sm:grid-cols-2 gap-4'>
                <FormField
                  control={form.control}
                  name='name'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Name</Trans>
                      </FormLabel>
                      <FormControl>
                        <Input placeholder={t`Display name`} {...field} />
                      </FormControl>
                      <FormMessage />
                    </FormItem>
                  )}
                />

                <FormField
                  control={form.control}
                  name='ticker'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Ticker</Trans>
                      </FormLabel>
                      <FormControl>
                        <Input placeholder={t`Currency Symbol`} {...field} />
                      </FormControl>
                      <FormMessage />
                    </FormItem>
                  )}
                />
              </div>

              <div className='grid sm:grid-cols-2 gap-4'>
                <FormField
                  control={form.control}
                  name='amount'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Amount</Trans>
                      </FormLabel>
                      <div className='relative'>
                        <FormControl>
                          <TokenAmountInput
                            {...field}
                            className='pr-12'
                            precision={3}
                            hideMaxButton
                          />
                        </FormControl>
                        <div className='pointer-events-none absolute inset-y-0 right-0 flex items-center pr-3'>
                          <span className='text-muted-foreground text-sm'>
                            CAT
                          </span>
                        </div>
                      </div>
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
                        <FeeAmountInput {...field} />
                      </FormControl>
                      <FormMessage />
                    </FormItem>
                  )}
                />
              </div>

              <FormField
                control={form.control}
                name='revocable'
                render={({ field }) => (
                  <FormItem className='flex items-center justify-between gap-4 rounded-lg border p-4'>
                    <div className='space-y-1'>
                      <Label htmlFor='revocable'>
                        <Trans>Revocable CAT</Trans>
                      </Label>
                      <p className='text-sm text-muted-foreground'>
                        <Trans>
                          Use this wallet&apos;s change address as the
                          token&apos;s revocation address.
                        </Trans>
                      </p>
                    </div>
                    <FormControl>
                      <Switch
                        id='revocable'
                        checked={field.value}
                        onCheckedChange={field.onChange}
                      />
                    </FormControl>
                  </FormItem>
                )}
              />

              {form.watch('revocable') && (
                <Alert variant='warning'>
                  <TriangleAlertIcon className='h-4 w-4' aria-hidden='true' />
                  <AlertTitle>
                    <Trans>Revocable CAT Warning</Trans>
                  </AlertTitle>
                  <AlertDescription>
                    <Trans>
                      Only issue a revocable CAT if you understand the risks.
                      Sage cannot revoke it; revocation currently requires
                      external tools.
                    </Trans>
                  </AlertDescription>
                </Alert>
              )}

              <FormField
                control={form.control}
                name='multiIssuance'
                render={({ field }) => (
                  <FormItem className='flex items-center justify-between gap-4 rounded-lg border p-4'>
                    <div className='space-y-1'>
                      <Label htmlFor='multiIssuance'>
                        <Trans>Multi-issuance</Trans>
                      </Label>
                      <p className='text-sm text-muted-foreground'>
                        <Trans>
                          Allow this wallet to issue more of the token later.
                        </Trans>
                      </p>
                    </div>
                    <FormControl>
                      <Switch
                        id='multiIssuance'
                        checked={field.value}
                        onCheckedChange={field.onChange}
                      />
                    </FormControl>
                  </FormItem>
                )}
              />

              {form.watch('multiIssuance') && (
                <Alert variant='warning'>
                  <TriangleAlertIcon className='h-4 w-4' aria-hidden='true' />
                  <AlertTitle>
                    <Trans>Multi-issuance CAT Warning</Trans>
                  </AlertTitle>
                  <AlertDescription>
                    <Trans>
                      The total supply will not be fixed. This wallet will be
                      able to increase it later, so holders must trust the
                      issuer.
                    </Trans>
                  </AlertDescription>
                </Alert>
              )}

              {isTransactionDisabled ? (
                <p role='status'>
                  <Trans>
                    Open a wallet with signing keys to issue a token.
                  </Trans>
                </p>
              ) : (
                Number(selectable_balance) === 0 && (
                  <p role='status'>
                    <Trans>
                      Issuing a token requires spendable {ticker} for the supply
                      and network fee. Receive funds and wait for sync to
                      finish.
                    </Trans>
                  </p>
                )
              )}
              {errors.root?.message && (
                <Alert variant='destructive'>
                  <AlertDescription>{errors.root.message}</AlertDescription>
                </Alert>
              )}
              <LoadingButton
                type='submit'
                loading={isSubmitting}
                loadingText={t`Preparing transaction…`}
                disabled={isTransactionDisabled}
                className='min-h-11'
              >
                <Trans>Issue Token</Trans>
              </LoadingButton>
            </fieldset>
          </form>
        </Form>
      </Container>

      {prepared && (
        <ConfirmationDialog
          response={prepared.response}
          close={() => setPrepared(null)}
          onConfirm={() => navigate('/wallet')}
          showRecipientDetails={false}
          additionalData={{
            title: t`Token Details`,
            content: (
              <TokenConfirmation
                type='issue'
                name={prepared.values.name}
                ticker={prepared.values.ticker}
                amount={prepared.values.amount}
                revocable={prepared.values.revocable}
                multiIssuance={prepared.values.multiIssuance}
              />
            ),
          }}
        />
      )}
    </>
  );
}
