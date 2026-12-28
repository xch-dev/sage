import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { useApps } from '@/contexts/AppsContext';
import { formatAppError } from '@/lib/apps/formatAppError';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';

interface Props {
  appId: string;
  name: string;
  onClose: () => void;
}

export function UninstallAppDialog({ appId, name, onClose }: Props) {
  const { uninstallApp, busyAppIds } = useApps();
  const [error, setError] = useState<string | null>(null);
  const busy = busyAppIds[appId];

  async function handleUninstall() {
    setError(null);
    try {
      await uninstallApp(appId);
      onClose();
    } catch (err) {
      setError(formatAppError(err));
    }
  }

  return (
    <Dialog open onOpenChange={busy ? undefined : onClose}>
      <DialogContent closeDisabled={busy}>
        <DialogHeader>
          <DialogTitle className='wrap-anywhere'>
            <Trans>Uninstall {name}?</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Sage will delete the app’s installed files. If the app is running,
              it will close and you may lose unsaved changes.
            </Trans>
          </DialogDescription>
        </DialogHeader>
        {error !== null && (
          <Alert variant='destructive' className='wrap-anywhere'>
            <AlertTitle>
              <Trans>Couldn’t uninstall the app</Trans>
            </AlertTitle>
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant='outline' disabled={busy} onClick={onClose}>
            <Trans>Cancel</Trans>
          </Button>
          <Button
            variant='destructive'
            disabled={busy}
            onClick={handleUninstall}
          >
            {busy ? <Trans>Uninstalling…</Trans> : <Trans>Uninstall</Trans>}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
