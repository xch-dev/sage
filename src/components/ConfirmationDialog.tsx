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
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import {
  AlertCircleIcon,
  CheckCircleIcon,
  CopyCheckIcon,
  CopyIcon,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import { toast } from 'react-toastify';
import { useIsMounted } from 'usehooks-ts';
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
  const isMounted = useIsMounted();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { isReadOnly, allowUnsigned } = useWallet();

  const isColdWalletUnsignedMode = isReadOnly && allowUnsigned;

  const [pending, setPending] = useState<'signing' | 'submitting' | null>(null);
  // Once dispatched, the wallet can no longer cancel the transaction.
  const submitting = pending === 'submitting';
  const [signature, setSignature] = useState<string | null>(null);
  const [jsonCopied, setJsonCopied] = useState(false);

  useEffect(() => {
    if (response !== null && 'spend_bundle' in response) {
      setSignature(response.spend_bundle.aggregated_signature);
    }
  }, [response]);

  const reset = () => {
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

  const copyJson = () => {
    writeText(json);
    setJsonCopied(true);
    setTimeout(() => setJsonCopied(false), 2000);
    toast.success(t`JSON copied to clipboard`);
  };

  const sign = async () => {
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
          setSignature(data.spend_bundle.aggregated_signature);
          toast.success(t`Transaction signed successfully`);
        })
        .catch(addError);
    }
  };

  const rawData = (
    <RawTransaction
      json={json}
      copied={jsonCopied}
      onCopy={copyJson}
      signed={!!signature}
      onSign={sign}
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
  copied,
  onCopy,
  signed,
  onSign,
  signDisabled,
}: {
  json: string;
  copied: boolean;
  onCopy: () => void;
  signed: boolean;
  onSign: () => void;
  signDisabled: boolean;
}) {
  return (
    <section className='space-y-3'>
      <h3 className='text-sm font-semibold'>
        <Trans>Raw data (JSON)</Trans>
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

        <Button variant='outline' size='sm' onClick={onCopy}>
          {copied ? (
            <CopyCheckIcon className='mr-1 h-4 w-4' aria-hidden='true' />
          ) : (
            <CopyIcon className='mr-1 h-4 w-4' aria-hidden='true' />
          )}
          {copied ? <Trans>Copied</Trans> : <Trans>Copy JSON</Trans>}
        </Button>
      </div>

      <div
        tabIndex={0}
        role='region'
        aria-label={t`Raw data (JSON)`}
        className='max-h-64 overflow-y-auto rounded-md bg-muted/50 p-3 font-mono text-xs break-all whitespace-pre-wrap text-foreground'
      >
        {json}
      </div>
    </section>
  );
}
