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
import { LoadingButton } from '@/components/ui/loading-button';
import { useApps } from '@/contexts/AppsContext';
import { formatAppError } from '@/lib/apps/formatAppError';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';

export interface UninstallTarget {
  appId: string;
  name: string;
  trigger: HTMLElement;
}

interface Props {
  target: UninstallTarget;
  onClose: () => void;
}

export function UninstallAppDialog({ target, onClose }: Props) {
  const { appId, name, trigger } = target;
  const { apps, uninstallApp, busyAppIds } = useApps();
  const [error, setError] = useState<string | null>(null);
  const busy = busyAppIds[appId];
  const hasDuplicateName = apps.some((app) =>
    app.kind === 'corrupted'
      ? app.id !== appId && app.manifestHeader?.name.trim() === name
      : app.common.identity.id !== appId &&
        app.common.activeSnapshot.manifest.name === name,
  );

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
      <DialogContent
        closeDisabled={busy}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          trigger.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle className='wrap-anywhere'>
            {t`Uninstall ${name}?`}
          </DialogTitle>
          <DialogDescription>
            {hasDuplicateName && (
              <span className='mb-2 block wrap-anywhere'>
                <Trans>App ID</Trans> <code>{appId}</code>
              </span>
            )}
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
          <LoadingButton
            variant='destructive'
            loading={busy}
            loadingText={t`Uninstalling…`}
            onClick={handleUninstall}
          >
            <Trans>Uninstall</Trans>
          </LoadingButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
