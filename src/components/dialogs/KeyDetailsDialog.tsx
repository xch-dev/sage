import { commands, KeyInfo, SecretKeyInfo } from '@/bindings';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { Trans } from '@lingui/react/macro';
import { useEffect, useRef, useState } from 'react';
import { Spoiler } from 'spoiled';
import { useTheme } from 'theme-o-rama';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '../ui/dialog';

export interface KeyDetailsDialogProps {
  keyInfo: KeyInfo | null;
  /** The names of the wallets that use this key. */
  walletNames: string[];
  onClose: () => void;
}

export function KeyDetailsDialog({
  keyInfo,
  walletNames,
  onClose,
}: KeyDetailsDialogProps) {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { currentTheme } = useTheme();
  const [secrets, setSecrets] = useState<SecretKeyInfo | null>(null);

  // A successful prompt changes `promptIfEnabled`, which mustn't fetch the secrets again.
  const promptRef = useRef(promptIfEnabled);
  useEffect(() => {
    promptRef.current = promptIfEnabled;
  }, [promptIfEnabled]);

  const fingerprint = keyInfo?.fingerprint ?? null;
  const hasSecrets = keyInfo?.has_secrets ?? false;

  useEffect(() => {
    setSecrets(null);

    if (fingerprint === null || !hasSecrets) return;

    let cancelled = false;

    (async () => {
      if (!(await promptRef.current())) return;

      commands
        .getSecretKey({ fingerprint })
        .then((data) => {
          if (!cancelled) setSecrets(data.secrets);
        })
        .catch(addError);
    })();

    return () => {
      cancelled = true;
    };
  }, [fingerprint, hasSecrets, addError]);

  const spoilerTheme = currentTheme?.mostLike ?? 'light';

  return (
    <Dialog open={keyInfo !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>
            <Trans>Key Details</Trans>
          </DialogTitle>
        </DialogHeader>
        {keyInfo && (
          <div className='space-y-4'>
            <div>
              <h3 className='font-semibold'>
                <Trans>Fingerprint</Trans>
              </h3>
              <p className='text-sm text-muted-foreground'>
                {keyInfo.fingerprint}
              </p>
            </div>
            <div>
              <h3 className='font-semibold'>
                <Trans>Wallet</Trans>
              </h3>
              <p className='text-sm text-muted-foreground'>
                {walletNames.length > 0 ? (
                  walletNames.join(', ')
                ) : (
                  <Trans>Not used by a wallet</Trans>
                )}
              </p>
            </div>
            <div>
              <h3 className='font-semibold'>
                <Trans>Public Key</Trans>
              </h3>
              <p className='break-all text-sm text-muted-foreground'>
                {keyInfo.public_key}
              </p>
            </div>
            {!hasSecrets && (
              <div>
                <h3 className='font-semibold'>
                  <Trans>Secret Key</Trans>
                </h3>
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    Not stored. Only the public key is in the keychain.
                  </Trans>
                </p>
              </div>
            )}
            {secrets && (
              <>
                <div>
                  <h3 className='font-semibold'>
                    <Trans>Secret Key</Trans>
                  </h3>
                  <p className='break-all text-sm text-muted-foreground'>
                    <Spoiler
                      className='block'
                      forceFallback
                      theme={spoilerTheme}
                    >
                      {secrets.secret_key}
                    </Spoiler>
                  </p>
                </div>
                {secrets.mnemonic && (
                  <div>
                    <h3 className='font-semibold'>
                      <Trans>Mnemonic</Trans>
                    </h3>
                    <p className='wrap-break-word text-sm text-muted-foreground'>
                      <Spoiler
                        className='block'
                        forceFallback
                        theme={spoilerTheme}
                      >
                        {secrets.mnemonic}
                      </Spoiler>
                    </p>
                  </div>
                )}
              </>
            )}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
