import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';
import { ServerStatusIndicator, SettingItem } from './SettingsSection';

const MAX_PORT = 65535;

interface ServerControlProps {
  running: boolean;
  /** Why the server isn't running, if it failed. */
  error: string | null;
  disabled?: boolean;
  onStart: () => void;
  onStop: () => void;
}

/** Shows whether a server is running, and starts or stops it for now. */
export function ServerControl({
  running,
  error,
  disabled,
  onStart,
  onStop,
}: ServerControlProps) {
  return (
    <div className='p-3'>
      <div className='flex items-center justify-between'>
        <ServerStatusIndicator running={running} />
        <Button
          variant={running ? 'destructive' : 'default'}
          size='sm'
          disabled={disabled}
          onClick={running ? onStop : onStart}
        >
          {running ? <Trans>Stop</Trans> : <Trans>Start</Trans>}
        </Button>
      </div>
      {!running && error && (
        <p className='mt-2 text-sm text-destructive'>{error}</p>
      )}
    </div>
  );
}

interface ServerPortSettingProps {
  description: string;
  /** Null until it's loaded. */
  savedPort: number | null;
  min: number;
  invalidMessage: string;
  disabled?: boolean;
  onSave: (port: number) => void;
}

/** A server's port, saved when the field loses focus. */
export function ServerPortSetting({
  description,
  savedPort,
  min,
  invalidMessage,
  disabled,
  onSave,
}: ServerPortSettingProps) {
  // Null until edited.
  const [editedPort, setEditedPort] = useState<string | null>(null);

  const portText = editedPort ?? savedPort?.toString() ?? '';
  const port = Number(portText);
  const invalid = !/^\d+$/.test(portText) || port < min || port > MAX_PORT;

  const save = () => {
    if (invalid) {
      // An invalid port isn't saved, so the field goes back to the saved one.
      setEditedPort(null);
    } else if (port !== savedPort) {
      onSave(port);
    }
  };

  return (
    <SettingItem
      label={t`Port`}
      description={description}
      control={
        <Input
          type='number'
          className='w-[120px]'
          min={min}
          max={MAX_PORT}
          value={portText}
          disabled={savedPort === null || disabled}
          onChange={(event) => setEditedPort(event.target.value)}
          onBlur={save}
        />
      }
    >
      {invalid && portText !== '' && (
        <p className='mt-2 text-sm text-destructive'>{invalidMessage}</p>
      )}
    </SettingItem>
  );
}
