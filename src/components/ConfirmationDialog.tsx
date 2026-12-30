import { CopyTextButton } from '@/components/CopyButton';
import { ActionBar } from '@/components/PageLayout';
import { TransactionReview } from '@/components/TransactionReview';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { LoadingButton } from '@/components/ui/loading-button';
import { useWallet } from '@/contexts/WalletContext';
import { useAddressContacts } from '@/hooks/useAddressContacts';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { useTransactionSummary } from '@/hooks/useTransactionSummary';
import { contactNeedsWarning } from '@/lib/contacts';
import { IDENTITY_SIGNATURE, stringifySpendBundle } from '@/lib/spendBundle';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { AlertCircleIcon, CheckCircleIcon } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import { toast } from 'react-toastify';
import { commands, TakeOfferResponse, TransactionResponse } from '../bindings';
import { ReadOnlyButton } from './ReadOnlyButton';
import { Alert, AlertDescription, AlertTitle } from './ui/alert';

export interface ConfirmationDialogProps {
  response: TransactionResponse | TakeOfferResponse | null;
  close: () => void;
  onConfirm?: () => void;
  additionalData?: {
    title: string;
    content: React.ReactNode;
  };
  showRecipientDetails?: boolean;
}

export default function ConfirmationDialog({
  response,
  close,
  onConfirm,
  additionalData,
  showRecipientDetails = true,
}: ConfirmationDialogProps) {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { isReadOnly, allowUnsigned } = useWallet();

  const isColdWalletUnsignedMode = isReadOnly && allowUnsigned;

  const [pending, setPending] = useState<'signing' | 'submitting' | null>(null);
  // Once dispatched, the wallet can no longer cancel the transaction.
  const submitting = pending === 'submitting';
  const [signature, setSignature] = useState<string | null>(null);

  // This component stays mounted when the dialog closes. A late signature
  // belongs only to the review that requested it, even if the same data reopens.
  const currentReview = useRef<{ active: boolean } | null>(null);
  useLayoutEffect(() => {
    const review = { active: response !== null };
    currentReview.current = review;
    setPending(null);
    setSignature(
      response && 'spend_bundle' in response
        ? response.spend_bundle.aggregated_signature
        : null,
    );
    return () => {
      review.active = false;
    };
  }, [response]);

  const reset = () => {
    if (currentReview.current) currentReview.current.active = false;
    setPending(null);
    setSignature(null);
    close();
  };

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

  const approve = async (action: 'sign' | 'submit') => {
    const review = currentReview.current;
    if (!response || !review?.active || pending) return;
    const coin_spends =
      'coin_spends' in response
        ? response.coin_spends
        : response.spend_bundle.coin_spends;
    let finalSignature = signature;
    let dispatched = false;
    try {
      if (!finalSignature && 'coin_spends' in response) {
        setPending('signing');
        if (!(await promptIfEnabled()) || !review.active) return;
        const data = await commands.signCoinSpends({ coin_spends });
        if (!review.active) return;
        finalSignature = data.spend_bundle.aggregated_signature;
        if (action === 'sign') {
          setSignature(finalSignature);
          toast.success(t`Transaction signed successfully`);
          return;
        }
      }
      if (action !== 'submit') return;
      setPending('submitting');
      dispatched = true;
      await commands.submitTransaction({
        spend_bundle: {
          coin_spends,
          aggregated_signature: finalSignature ?? '',
        },
      });
      // Once sent, report success even if the user left the dialog.
      toast.success(t`Transaction submitted successfully`);
      if (!review.active) return;
      onConfirm?.();
      reset();
    } catch (error) {
      if (dispatched || review.active) addError(error);
      if (review.active && action === 'submit') reset();
    } finally {
      if (review.active) setPending(null);
    }
  };

  const rawData = (
    <RawTransaction
      json={json}
      signed={!!signature}
      onSign={() => void approve('sign')}
      signDisabled={!!pending || !!signature || isReadOnly}
    />
  );

  return (
    <Dialog open={!!response} onOpenChange={submitting ? undefined : reset}>
      <DialogContent variant='sheet' closeDisabled={submitting}>
        <DialogHeader className='shrink-0 p-5 pb-3'>
          <DialogTitle className='leading-snug wrap-anywhere'>
            {response && showRecipientDetails ? (
              <SendTitle response={response} />
            ) : (
              <Trans>Confirm Transaction</Trans>
            )}
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Please review the transaction details before submitting.
            </Trans>
          </DialogDescription>
        </DialogHeader>

        <div className='min-h-0 flex-1 space-y-4 overflow-y-auto px-5 pb-5'>
          {isColdWalletUnsignedMode && (
            <div className='space-y-3 rounded-lg border p-4'>
              <p className='text-sm'>
                <Trans>
                  Cold wallets cannot sign transactions. Copy the JSON and sign
                  externally.
                </Trans>
              </p>
              {rawData}
            </div>
          )}

          {response && (
            <TransactionReview
              summary={response.summary}
              source='wallet'
              showSent={showRecipientDetails}
              rawData={isColdWalletUnsignedMode ? undefined : rawData}
            >
              {additionalData && (
                <section className='space-y-2'>
                  <h3 className='text-sm font-medium'>
                    {additionalData.title}
                  </h3>
                  <div className='w-full text-sm whitespace-pre-wrap wrap-anywhere'>
                    {additionalData.content}
                  </div>
                </section>
              )}
            </TransactionReview>
          )}
        </div>

        <ActionBar className='shrink-0 border-t p-4'>
          <Button variant='outline' disabled={submitting} onClick={reset}>
            <Trans>Cancel</Trans>
          </Button>
          {isColdWalletUnsignedMode ? (
            <Button disabled>
              <Trans>Submit</Trans>
            </Button>
          ) : (
            <LoadingButton
              loading={pending !== null}
              loadingText={pending === 'signing' ? t`Signing` : t`Submitting`}
              onClick={() => void approve('submit')}
            >
              {showRecipientDetails ? (
                <Trans>Send</Trans>
              ) : (
                <Trans>Submit</Trans>
              )}
            </LoadingButton>
          )}
        </ActionBar>
      </DialogContent>
    </Dialog>
  );
}

/** Asks about the send itself when it can be said in one line. */
function SendTitle({
  response,
}: {
  response: TransactionResponse | TakeOfferResponse;
}) {
  const { sent } = useTransactionSummary(response.summary);
  const recipients = new Set(sent.flatMap((group) => group.recipients));
  const recipient = recipients.size === 1 ? [...recipients][0] : null;
  const contacts = useAddressContacts(recipient);

  if (sent.length !== 1) return <Trans>Confirm Transaction</Trans>;

  const amount = sent[0].total;
  // A name that may be out of date is only shown with the address, where there's a warning on it.
  const name =
    contacts.length === 1 && !contactNeedsWarning(contacts[0])
      ? contacts[0].name
      : null;

  return name ? (
    <Trans>
      Send {amount} to {name}?
    </Trans>
  ) : (
    <Trans>Send {amount}?</Trans>
  );
}

/** The transaction itself, to sign or submit somewhere else. */
function RawTransaction({
  json,
  signed,
  onSign,
  signDisabled,
}: {
  json: string;
  signed: boolean;
  onSign: () => void;
  signDisabled: boolean;
}) {
  return (
    <section className='space-y-3'>
      <h3 className='text-sm font-semibold'>
        <Trans>Raw Data (JSON)</Trans>
      </h3>
      <Alert variant='warning'>
        <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
        <AlertTitle>
          <Trans>Advanced Feature</Trans>
        </AlertTitle>
        <AlertDescription>
          <Trans>
            This is the raw JSON spend bundle for this transaction. If you sign
            it, the transaction can be submitted to the mempool externally.
          </Trans>
        </AlertDescription>
      </Alert>

      <div className='flex flex-wrap items-center gap-2'>
        <ReadOnlyButton size='sm' onClick={onSign} disabled={signDisabled}>
          {signed ? (
            <>
              <CheckCircleIcon className='mr-1 h-4 w-4' aria-hidden='true' />
              <Trans>Signed</Trans>
            </>
          ) : (
            <Trans>Sign Transaction</Trans>
          )}
        </ReadOnlyButton>

        <CopyTextButton variant='outline' size='sm' value={json}>
          <Trans>Copy JSON</Trans>
        </CopyTextButton>
      </div>

      <div
        tabIndex={0}
        role='region'
        aria-label={t`Raw Data (JSON)`}
        className='max-h-64 overflow-y-auto rounded-md bg-muted/50 p-3 font-mono text-xs break-all whitespace-pre-wrap text-foreground'
      >
        {json}
      </div>
    </section>
  );
}
