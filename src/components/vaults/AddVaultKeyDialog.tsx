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
import { useVault } from '@/contexts/VaultContext';
import { useAttachVaultKey } from '@/hooks/useAttachVaultKey';
import { toCustomError } from '@/lib/errors';
import { isPossibleKey } from '@/lib/vaults';
import { cleanKey } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';
import { WordsField } from './WordsField';

/** Adds a key that the open vault already has to Sage. */
export function AddVaultKeyDialog({ onClose }: { onClose: () => void }) {
  const { refreshVault } = useVault();
  const { attach, pending } = useAttachVaultKey();
  const [words, setWords] = useState('');
  const [error, setError] = useState<string | null>(null);

  const add = async (event: React.FormEvent) => {
    event.preventDefault();
    setError(null);

    try {
      await attach(cleanKey(words));
      onClose();
    } catch (error) {
      setError(toCustomError(error).reason);
      void refreshVault();
    }
  };

  return (
    <Dialog open onOpenChange={(open) => !open && !pending && onClose()}>
      <DialogContent>
        <form onSubmit={add} className='space-y-4'>
          <DialogHeader>
            <DialogTitle>
              <Trans>Add a key</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                Enter the words of one of this vault&apos;s keys. Sage keeps
                them on this device. This doesn&apos;t change the vault itself.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <WordsField
            label={<Trans>Words of the everyday or recovery key</Trans>}
            value={words}
            onChange={setWords}
            error={error}
          />
          <DialogFooter className='gap-2'>
            <Button
              type='button'
              variant='outline'
              disabled={pending}
              onClick={onClose}
            >
              <Trans>Cancel</Trans>
            </Button>
            <LoadingButton
              type='submit'
              loading={pending}
              loadingText={t`Adding`}
              disabled={!isPossibleKey(words)}
            >
              <Trans>Add key</Trans>
            </LoadingButton>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
