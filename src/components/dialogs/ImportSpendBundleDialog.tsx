import { commands, SpendBundleJson, TransactionSummary } from '@/bindings';
import { useBiometric } from '@/hooks/useBiometric';
import { useCopied } from '@/hooks/useCopied';
import { useErrors } from '@/hooks/useErrors';
import {
  isUnsigned,
  parseSpendBundle,
  SpendBundleParseError,
  stringifySpendBundle,
} from '@/lib/spendBundle';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import {
  AlertCircleIcon,
  CheckCircleIcon,
  CopyCheckIcon,
  CopyIcon,
  PenLineIcon,
} from 'lucide-react';
import { useRef, useState } from 'react';
import { toast } from 'react-toastify';
import { ActionBar } from '../PageLayout';
import { TransactionReview } from '../TransactionReview';
import { ReadOnlyButton } from '../ReadOnlyButton';
import { Alert, AlertDescription, AlertTitle } from '../ui/alert';
import { Badge } from '../ui/badge';
import { Button } from '../ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '../ui/dialog';
import { LoadingButton } from '../ui/loading-button';
import { Textarea } from '../ui/textarea';

export interface ImportSpendBundleDialogProps {
  open: boolean;
  setOpen: (open: boolean) => void;
  onSubmitted?: () => void;
}

export function ImportSpendBundleDialog({
  open,
  setOpen,
  onSubmitted,
}: ImportSpendBundleDialogProps) {
  const { addError } = useErrors();
  const { copied, copy } = useCopied();
  const { promptIfEnabled } = useBiometric();

  const [input, setInput] = useState('');
  const [parseError, setParseError] = useState<string | null>(null);
  const [spendBundle, setSpendBundle] = useState<SpendBundleJson | null>(null);
  const [summary, setSummary] = useState<TransactionSummary | null>(null);
  const [signedByWallet, setSignedByWallet] = useState(false);
  const [confirmUnsigned, setConfirmUnsigned] = useState(false);
  const [pending, setPending] = useState<'preview' | 'sign' | 'submit' | null>(
    null,
  );

  // Bumped whenever the dialog is reset, so responses to requests started
  // before that are ignored instead of overwriting the new state.
  const requestId = useRef(0);

  const unsigned = spendBundle
    ? isUnsigned(spendBundle.aggregated_signature)
    : false;

  const reset = () => {
    requestId.current += 1;
    setInput('');
    setParseError(null);
    setSpendBundle(null);
    setSummary(null);
    setSignedByWallet(false);
    setConfirmUnsigned(false);
    setPending(null);
  };

  const close = () => {
    reset();
    setOpen(false);
  };

  const back = () => {
    requestId.current += 1;
    setPending(null);
    setSpendBundle(null);
    setSummary(null);
    setSignedByWallet(false);
    setConfirmUnsigned(false);
  };

  const preview = async () => {
    let bundle: SpendBundleJson;

    try {
      bundle = parseSpendBundle(input);
    } catch (error) {
      if (error instanceof SpendBundleParseError) {
        setParseError(error.message);
        return;
      }
      throw error;
    }

    setParseError(null);
    setPending('preview');

    const id = requestId.current;

    try {
      const data = await commands
        .viewCoinSpends({ coin_spends: bundle.coin_spends })
        .catch(addError);

      if (!data || id !== requestId.current) return;

      setSpendBundle(bundle);
      setSummary(data.summary);
    } finally {
      if (id === requestId.current) setPending(null);
    }
  };

  const sign = async () => {
    if (!spendBundle) return;

    const id = requestId.current;

    if (!(await promptIfEnabled()) || id !== requestId.current) return;

    setPending('sign');

    try {
      // The backend adds this wallet's signatures to the existing one, and
      // returns it unchanged if they are already included.
      const data = await commands
        .signCoinSpends({
          coin_spends: spendBundle.coin_spends,
          partial: true,
          aggregated_signature: spendBundle.aggregated_signature,
        })
        .catch(addError);

      if (!data || id !== requestId.current) return;

      const signature = data.spend_bundle.aggregated_signature;

      if (
        signature.toLowerCase() ===
        spendBundle.aggregated_signature.toLowerCase()
      ) {
        toast.info(t`This wallet has no signatures to add to this bundle`);
        return;
      }

      setSpendBundle({ ...spendBundle, aggregated_signature: signature });
      setSignedByWallet(true);
      setConfirmUnsigned(false);
      toast.success(t`Spend bundle signed successfully`);
    } finally {
      if (id === requestId.current) setPending(null);
    }
  };

  const submit = async () => {
    if (!spendBundle) return;

    if (unsigned && !confirmUnsigned) {
      setConfirmUnsigned(true);
      return;
    }

    setPending('submit');

    const id = requestId.current;

    try {
      const data = await commands
        .submitTransaction({ spend_bundle: spendBundle })
        .catch(addError);

      if (!data) return;

      toast.success(t`Transaction submitted successfully`);
      onSubmitted?.();
      if (id === requestId.current) close();
    } finally {
      if (id === requestId.current) setPending(null);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(open) => !open && close()}>
      <DialogContent className='max-w-xl max-h-[90vh] flex flex-col'>
        <DialogHeader>
          <DialogTitle>
            <Trans>Import Spend Bundle</Trans>
          </DialogTitle>
          <DialogDescription>
            {spendBundle ? (
              <Trans>
                Review the spend bundle below. You can add this wallet&apos;s
                signature, copy the result, or submit it to the network.
              </Trans>
            ) : (
              <Trans>
                Paste a JSON spend bundle with coin spends and an aggregated
                signature to review, sign, or submit it.
              </Trans>
            )}
          </DialogDescription>
        </DialogHeader>

        {spendBundle && summary ? (
          <div className='flex flex-col gap-3 overflow-y-auto min-h-0'>
            <div className='flex items-center gap-2 text-sm'>
              <Trans>Signature</Trans>
              {unsigned ? (
                <Badge variant='destructive'>
                  <Trans>Unsigned</Trans>
                </Badge>
              ) : (
                <Badge>
                  <Trans>Signed</Trans>
                </Badge>
              )}
            </div>

            <TransactionReview summary={summary} source='external' />

            {confirmUnsigned && (
              <Alert variant='warning'>
                <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
                <AlertTitle>
                  <Trans>Submit unsigned spend bundle?</Trans>
                </AlertTitle>
                <AlertDescription>
                  <Trans>
                    This spend bundle has no signature. It will be rejected
                    unless none of its coin spends require one.
                  </Trans>
                </AlertDescription>
              </Alert>
            )}
          </div>
        ) : (
          <div className='flex flex-col gap-3'>
            <Textarea
              value={input}
              onChange={(e) => {
                setInput(e.target.value);
                setParseError(null);
              }}
              placeholder={t`Paste spend bundle JSON`}
              aria-label={t`Spend bundle JSON`}
              className='min-h-[200px] font-mono text-xs'
              autoFocus
            />

            {parseError && (
              <Alert variant='destructive'>
                <AlertCircleIcon className='h-4 w-4' aria-hidden='true' />
                <AlertTitle>
                  <Trans>Invalid Spend Bundle</Trans>
                </AlertTitle>
                <AlertDescription className='break-all'>
                  {parseError}
                </AlertDescription>
              </Alert>
            )}
          </div>
        )}

        <ActionBar>
          {spendBundle && summary ? (
            <>
              <Button
                variant='ghost'
                onClick={back}
                disabled={pending !== null}
              >
                <Trans>Back</Trans>
              </Button>
              <Button
                variant='outline'
                onClick={() =>
                  spendBundle && copy(stringifySpendBundle(spendBundle))
                }
                disabled={pending !== null}
              >
                {copied ? (
                  <CopyCheckIcon className='h-4 w-4 mr-1' aria-hidden='true' />
                ) : (
                  <CopyIcon className='h-4 w-4 mr-1' aria-hidden='true' />
                )}
                <span aria-live='polite'>
                  {copied ? <Trans>Copied</Trans> : <Trans>Copy</Trans>}
                </span>
              </Button>
              <ReadOnlyButton
                variant='outline'
                requiresSigning
                disabledTooltip={
                  <Trans>
                    Cold wallets cannot sign transactions. Copy the JSON and
                    sign externally.
                  </Trans>
                }
                onClick={sign}
                disabled={pending !== null || signedByWallet}
              >
                {signedByWallet ? (
                  <CheckCircleIcon
                    className='h-4 w-4 mr-1'
                    aria-hidden='true'
                  />
                ) : (
                  <PenLineIcon className='h-4 w-4 mr-1' aria-hidden='true' />
                )}
                {signedByWallet ? <Trans>Signed</Trans> : <Trans>Sign</Trans>}
              </ReadOnlyButton>
              <LoadingButton
                loading={pending === 'submit'}
                loadingText={t`Submitting`}
                onClick={submit}
                disabled={pending !== null}
                variant={confirmUnsigned ? 'destructive' : 'default'}
              >
                {confirmUnsigned ? (
                  <Trans>Submit Anyway</Trans>
                ) : (
                  <Trans>Submit</Trans>
                )}
              </LoadingButton>
            </>
          ) : (
            <>
              <Button variant='ghost' onClick={close}>
                <Trans>Cancel</Trans>
              </Button>
              <LoadingButton
                loading={pending === 'preview'}
                loadingText={t`Loading`}
                onClick={preview}
                disabled={!input.trim()}
              >
                <Trans>Review</Trans>
              </LoadingButton>
            </>
          )}
        </ActionBar>
      </DialogContent>
    </Dialog>
  );
}
