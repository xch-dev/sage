import { NewVaultKey, VaultPayer } from '@/bindings';
import { SwitchRow } from '@/components/PageLayout';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Plus, X } from 'lucide-react';
import { useId } from 'react';

export interface EverydayKeys {
  keys: NewVaultKey[];
  /** How many of them have to sign. */
  threshold: number;
}

export const NEW_EVERYDAY_KEY: EverydayKeys = {
  keys: [{ kind: 'new' }],
  threshold: 1,
};

const MAX_KEYS = 10;
const NEW_KEY = 'new';

const keyValue = (key: NewVaultKey) =>
  key.kind === 'new' ? NEW_KEY : key.fingerprint.toString();

/** Which keys approve what a vault sends. By default, there's a single new one. */
export function EverydayKeysField({
  value,
  onChange,
  wallets,
}: {
  value: EverydayKeys;
  onChange: (value: EverydayKeys) => void;
  /** The wallets whose words can back up a key. */
  wallets: VaultPayer[];
}) {
  const id = useId();
  const { keys, threshold } = value;
  const count = keys.length;
  const isSeveral = count > 1;
  const used = new Set(keys.map(keyValue));

  const setKeys = (keys: NewVaultKey[]) =>
    onChange({ keys, threshold: Math.min(threshold, keys.length) });

  const setKey = (index: number, selected: string) =>
    setKeys(
      keys.map((key, i) =>
        i !== index
          ? key
          : selected === NEW_KEY
            ? { kind: 'new' }
            : { kind: 'wallet', fingerprint: Number(selected) },
      ),
    );

  return (
    <>
      <div className='space-y-2'>
        <Label htmlFor={`${id}-0`}>
          {isSeveral ? (
            <Trans>Everyday keys</Trans>
          ) : (
            <Trans>Everyday key</Trans>
          )}
        </Label>
        {keys.map((key, index) => {
          const number = index + 1;
          return (
            // Keys that are still to be made can't be told apart otherwise.
            // eslint-disable-next-line react/no-array-index-key
            <div key={index} className='flex gap-2'>
              <Select
                value={keyValue(key)}
                onValueChange={(selected) => setKey(index, selected)}
              >
                <SelectTrigger
                  id={`${id}-${index}`}
                  aria-label={isSeveral ? t`Everyday key ${number}` : undefined}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NEW_KEY}>
                    <Trans>New key</Trans>
                  </SelectItem>
                  {wallets.map(({ fingerprint, name }) => (
                    <SelectItem
                      key={fingerprint}
                      value={fingerprint.toString()}
                      disabled={
                        used.has(fingerprint.toString()) &&
                        keyValue(key) !== fingerprint.toString()
                      }
                    >
                      <Trans>From wallet {name}</Trans>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {count > 2 && (
                <Button
                  type='button'
                  variant='ghost'
                  size='icon'
                  className='shrink-0'
                  title={t`Remove key ${number}`}
                  aria-label={t`Remove key ${number}`}
                  onClick={() => setKeys(keys.filter((_, i) => i !== index))}
                >
                  <X className='h-4 w-4' aria-hidden='true' />
                </Button>
              )}
            </div>
          );
        })}
        {keys.some((key) => key.kind === 'wallet') && (
          <p className='text-sm text-muted-foreground'>
            <Trans>
              Sage makes a separate key from the wallet&apos;s seed phrase, so
              those words restore both.
            </Trans>
          </p>
        )}
        {isSeveral && count < MAX_KEYS && (
          <Button
            type='button'
            variant='outline'
            size='sm'
            onClick={() => setKeys([...keys, { kind: 'new' }])}
          >
            <Plus className='mr-1.5 h-4 w-4' aria-hidden='true' />
            <Trans>Add another key</Trans>
          </Button>
        )}
      </div>
      <SwitchRow
        label={<Trans>Use more than one key</Trans>}
        description={
          <Trans>Such as any 2 of 3 keys. Sage has all of them at first.</Trans>
        }
        checked={isSeveral}
        onChange={(isOn) =>
          onChange(
            isOn
              ? { keys: [...keys, { kind: 'new' }], threshold: 2 }
              : { keys: keys.slice(0, 1), threshold: 1 },
          )
        }
      />
      {isSeveral && (
        <div className='flex items-center justify-between gap-4'>
          <Label htmlFor={`${id}-threshold`}>
            <Trans>How many have to sign</Trans>
          </Label>
          <Select
            value={threshold.toString()}
            onValueChange={(selected) =>
              onChange({ keys, threshold: Number(selected) })
            }
          >
            <SelectTrigger id={`${id}-threshold`} className='w-28'>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {keys.map((_, index) => {
                const needed = index + 1;
                return (
                  <SelectItem key={needed} value={needed.toString()}>
                    <Trans>
                      {needed} of {count}
                    </Trans>
                  </SelectItem>
                );
              })}
            </SelectContent>
          </Select>
        </div>
      )}
    </>
  );
}
