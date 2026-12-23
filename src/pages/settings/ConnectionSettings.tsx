import { siteName } from '@/walletconnect/siteName';
import { PasteInput } from '@/components/PasteInput';
import { Input } from '@/components/ui/input';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { useScannerOrClipboard } from '@/hooks/useScannerOrClipboard';
import { useWalletConnect } from '@/hooks/useWalletConnect';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { platform } from '@tauri-apps/plugin-os';
import { TrashIcon } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { commands, RpcStatus } from '../../bindings';
import { SettingItem, SettingsSection } from './SettingsSection';

export function ConnectionSettings() {
  const isMobile = platform() === 'ios' || platform() === 'android';

  return (
    <>
      <WalletConnectSettings />
      {!isMobile && <RpcSettings />}
    </>
  );
}

function WalletConnectSettings() {
  const { pair, sessions, disconnect, connecting } = useWalletConnect();
  const [uri, setUri] = useState<string>('');
  const [error, setError] = useState<string | null>(null);
  const { handleScanOrPaste, handleScanImage } = useScannerOrClipboard(
    (scanResValue) => {
      setUri(scanResValue);
    },
  );

  const handlePair = async () => {
    try {
      setError(null);
      await pair(uri);
      setUri('');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to connect');
    }
  };

  return (
    <SettingsSection title={t`WalletConnect`}>
      {sessions.length > 0 ? (
        sessions.map((session) => (
          <div
            key={session.topic}
            className='px-4 py-4 flex items-center justify-between gap-4'
          >
            <div className='flex gap-3 items-center'>
              <img
                src={session.peer?.metadata?.icons?.[0] ?? ''}
                alt={siteName(session.peer?.metadata) ?? t`Unknown App`}
                className='h-8 w-8 rounded-full'
              />
              <span className='font-medium'>
                {siteName(session.peer?.metadata) ?? t`Unknown App`}
              </span>
            </div>
            <Button
              variant='destructive'
              size='icon'
              onClick={() => disconnect(session.topic)}
            >
              <TrashIcon className='h-4 w-4' />
            </Button>
          </div>
        ))
      ) : (
        <div className='p-3 text-sm text-muted-foreground'>
          <Trans>No active sessions</Trans>
        </div>
      )}

      <div className='p-3'>
        <div className='flex flex-col gap-2'>
          <div className='flex gap-2 items-center'>
            <PasteInput
              value={uri}
              placeholder={t`WalletConnect URI`}
              onChange={(e) => setUri(e.target.value)}
              onEndIconClick={handleScanOrPaste}
              onScanImage={handleScanImage}
              disabled={connecting}
            />

            <Button onClick={handlePair} disabled={connecting} size='sm'>
              {connecting ? (
                <Trans>Connecting...</Trans>
              ) : (
                <Trans>Connect</Trans>
              )}
            </Button>
          </div>

          {error && <span className='text-sm text-destructive'>{error}</span>}
        </div>
      </div>
    </SettingsSection>
  );
}

export function RpcSettings() {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();

  const [status, setStatus] = useState<RpcStatus>({
    running: false,
    error: null,
  });
  const [runOnStartup, setRunOnStartup] = useState(false);

  const refreshStatus = useCallback(
    () => commands.getRpcStatus().then(setStatus).catch(addError),
    [addError],
  );

  useEffect(() => {
    refreshStatus();
    commands.getRpcRunOnStartup().then(setRunOnStartup).catch(addError);

    // Poll RPC status
    const interval = setInterval(refreshStatus, 1000);

    return () => clearInterval(interval);
  }, [addError, refreshStatus]);

  const start = async () => {
    if (!(await promptIfEnabled())) return;

    commands.startRpcServer().catch(addError).finally(refreshStatus);
  };

  const stop = () => {
    commands.stopRpcServer().catch(addError).finally(refreshStatus);
  };

  const toggleRunOnStartup = async (checked: boolean) => {
    if (!(await promptIfEnabled())) return;

    commands
      .setRpcRunOnStartup(checked)
      .catch(addError)
      .then(() => setRunOnStartup(checked));
  };

  return (
    <SettingsSection title={t`RPC Server`}>
      <div className='p-3'>
        <div className='flex items-center justify-between'>
          <div className='flex items-center gap-3'>
            <div
              className={`h-3 w-3 rounded-full ${
                status.running ? 'bg-green-500' : 'bg-red-500'
              }`}
            />
            <span className='font-medium'>
              {status.running ? <Trans>Running</Trans> : <Trans>Stopped</Trans>}
            </span>
          </div>
          <Button
            variant={status.running ? 'destructive' : 'default'}
            size='sm'
            onClick={status.running ? stop : start}
          >
            {status.running ? <Trans>Stop</Trans> : <Trans>Start</Trans>}
          </Button>
        </div>
        {!status.running && status.error && (
          <p className='mt-2 text-sm text-destructive'>{status.error}</p>
        )}
      </div>

      <SettingItem
        label={t`Run on Startup`}
        description={t`Automatically start the RPC server when the app launches`}
        control={
          <Switch checked={runOnStartup} onCheckedChange={toggleRunOnStartup} />
        }
      />

      <RpcPortSetting />
    </SettingsSection>
  );
}

function RpcPortSetting() {
  const { addError } = useErrors();

  const [savedPort, setSavedPort] = useState<number | null>(null);
  const [portText, setPortText] = useState('');

  useEffect(() => {
    commands
      .getRpcPort()
      .then((port) => {
        setSavedPort(port);
        setPortText(port.toString());
      })
      .catch(addError);
  }, [addError]);

  const port = Number(portText);
  const invalid = !/^\d+$/.test(portText) || port < 1 || port > 65535;

  const save = () => {
    if (invalid) {
      // An invalid port isn't saved, so the field goes back to the saved one.
      if (savedPort !== null) setPortText(savedPort.toString());
      return;
    }

    if (port === savedPort) return;

    commands
      .setRpcPort(port)
      .then(() => setSavedPort(port))
      .catch(addError);
  };

  return (
    <SettingItem
      label={t`Port`}
      description={t`The port the RPC server listens on. A change applies the next time the server starts.`}
      control={
        <Input
          type='number'
          className='w-[120px]'
          min={1}
          max={65535}
          value={portText}
          disabled={savedPort === null}
          onChange={(event) => setPortText(event.target.value)}
          onBlur={save}
        />
      }
    >
      {invalid && portText !== '' && (
        <p className='mt-2 text-sm text-destructive'>
          <Trans>The port must be between 1 and 65535</Trans>
        </p>
      )}
    </SettingItem>
  );
}
