import { commands } from '@/bindings';
import { Alert, AlertDescription } from '@/components/ui/alert';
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
import { CustomError } from '@/contexts/ErrorContext';
import { useNetwork } from '@/hooks/useNetwork';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { CircleCheck } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

interface SubmitToSplashDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  offerIds: string[];
}

/** Asks before sending offers to the user's Splash node, and shows how it went. */
export function SubmitToSplashDialog({
  open,
  onOpenChange,
  offerIds,
}: SubmitToSplashDialogProps) {
  // Mounted only while it's open, so that it starts over each time.
  return open ? (
    <OpenDialog onClose={() => onOpenChange(false)} offerIds={offerIds} />
  ) : null;
}

interface OpenDialogProps {
  onClose: () => void;
  offerIds: string[];
}

function OpenDialog({ onClose, offerIds }: OpenDialogProps) {
  const { isTestnet } = useNetwork();

  const [nodeUrl, setNodeUrl] = useState<string | null>(null);
  const [submitted, setSubmitted] = useState<string[]>([]);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [errors, setErrors] = useState<string[]>([]);

  // Unlike state, this is already set for a second click in the same render.
  const isBusy = useRef(false);
  const isStopped = useRef(false);

  const remaining = offerIds.filter((id) => !submitted.includes(id));
  const total = offerIds.length;
  const submittedCount = submitted.length;
  const isDone = remaining.length === 0;
  const isMultiple = total > 1;

  useEffect(() => {
    commands
      .networkConfig()
      .then((config) => setNodeUrl(config.splash_node_url))
      .catch((error: CustomError) => setErrors([error.reason]));

    return () => {
      isStopped.current = true;
    };
  }, []);

  const submit = async () => {
    if (isBusy.current || nodeUrl === null) return;

    isBusy.current = true;
    isStopped.current = false;
    setIsSubmitting(true);
    setErrors([]);

    const reasons = new Set<string>();

    for (const offerId of remaining) {
      if (isStopped.current) break;

      try {
        await commands.submitOfferToSplash({
          offer_id: offerId,
          node_url: nodeUrl,
        });
        setSubmitted((ids) => [...ids, offerId]);
      } catch (error) {
        const { kind, reason } = error as CustomError;
        reasons.add(reason);
        // The node isn't answering, so it won't take the rest either.
        if (kind === 'internal') break;
      }
    }

    setErrors([...reasons]);
    setIsSubmitting(false);
    isBusy.current = false;
  };

  return (
    <Dialog open onOpenChange={(open) => !open && !isSubmitting && onClose()}>
      <DialogContent closeDisabled={isSubmitting}>
        <DialogHeader>
          <DialogTitle>
            {isDone ? (
              <Trans>Submitted to Splash</Trans>
            ) : isMultiple ? (
              <Trans>Submit {total} offers to Splash?</Trans>
            ) : (
              <Trans>Submit offer to Splash?</Trans>
            )}
          </DialogTitle>
          <DialogDescription>
            {isDone ? (
              isMultiple ? (
                <Trans>
                  Your Splash node accepted the offers, and will broadcast them
                  to the peers it&apos;s connected to.
                </Trans>
              ) : (
                <Trans>
                  Your Splash node accepted the offer, and will broadcast it to
                  the peers it&apos;s connected to.
                </Trans>
              )
            ) : isMultiple ? (
              <Trans>
                This makes the offers public. The Splash node below will
                broadcast them to everyone on the Splash network, where anyone
                can take them. This can&apos;t be undone, but you can cancel the
                offers on-chain.
              </Trans>
            ) : (
              <Trans>
                This makes the offer public. The Splash node below will
                broadcast it to everyone on the Splash network, where anyone can
                take it. This can&apos;t be undone, but you can cancel the offer
                on-chain.
              </Trans>
            )}
          </DialogDescription>
        </DialogHeader>

        <div className='min-w-0 space-y-3 text-sm'>
          <div className='rounded-md border p-3'>
            <div className='text-muted-foreground'>
              <Trans>Splash node</Trans>
            </div>
            <div className='break-all font-mono'>{nodeUrl ?? '…'}</div>
          </div>

          {!isDone && (
            <p className='text-muted-foreground'>
              <Trans>
                You can change the node in Settings, under Network &amp; Sync.
              </Trans>
              {isTestnet && (
                <>
                  {' '}
                  <Trans>
                    You&apos;re on a testnet, so the node must have been started
                    with --testnet.
                  </Trans>
                </>
              )}
            </p>
          )}

          <div role='status'>
            {isMultiple && (isSubmitting || submittedCount > 0) && (
              <p>
                <Trans>
                  {submittedCount} of {total} offers submitted
                </Trans>
              </p>
            )}
            {isDone && !isMultiple && (
              <p className='flex items-center gap-2'>
                <CircleCheck className='h-4 w-4' aria-hidden='true' />
                <Trans>Offer submitted</Trans>
              </p>
            )}
          </div>

          {errors.length > 0 && (
            <Alert variant='destructive'>
              <AlertDescription className='wrap-anywhere space-y-1'>
                {errors.map((error) => (
                  <p key={error}>{error}</p>
                ))}
              </AlertDescription>
            </Alert>
          )}
        </div>

        <DialogFooter>
          {isDone ? (
            <Button onClick={onClose}>
              <Trans>Done</Trans>
            </Button>
          ) : (
            <>
              {isSubmitting && isMultiple ? (
                <Button
                  variant='outline'
                  onClick={() => {
                    isStopped.current = true;
                  }}
                >
                  <Trans>Stop</Trans>
                </Button>
              ) : (
                <Button
                  variant='outline'
                  onClick={onClose}
                  disabled={isSubmitting}
                >
                  {errors.length > 0 || submittedCount > 0 ? (
                    <Trans>Close</Trans>
                  ) : (
                    <Trans>Cancel</Trans>
                  )}
                </Button>
              )}
              <LoadingButton
                onClick={submit}
                loading={isSubmitting}
                loadingText={t`Submitting...`}
                disabled={nodeUrl === null}
              >
                {errors.length > 0 ? (
                  <Trans>Try Again</Trans>
                ) : (
                  <Trans>Submit to Splash</Trans>
                )}
              </LoadingButton>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
