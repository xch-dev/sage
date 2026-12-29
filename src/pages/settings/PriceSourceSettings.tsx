import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { usePriceSources } from '@/hooks/usePriceSources';
import {
  builtInSource,
  BuiltInPriceSource,
  PriceSourceSetting,
} from '@/lib/priceSources';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { ArrowDownIcon, ArrowUpIcon, TrashIcon } from 'lucide-react';
import { useState } from 'react';
import { SettingItem, SettingsSection } from './SettingsSection';

function priceSourceProvides(source: BuiltInPriceSource | null) {
  switch (source?.kind) {
    case 'dexie':
      return t`CAT prices, names and icons (names are saved in the wallet)`;
    case 'coingecko':
      return t`XCH rate in your currency`;
    default:
      return t`CAT prices, XCH/USD rate (used when the currency is USD), and names, tickers and icons a token lacks`;
  }
}

function priceSourceName(source: PriceSourceSetting) {
  const builtIn = builtInSource(source.id);
  if (builtIn) return builtIn.name;

  try {
    return new URL(source.url ?? '').host;
  } catch {
    return source.url ?? source.id;
  }
}

export function PriceSourceSettings() {
  const { sources, setEnabled, move, remove, addCustom } = usePriceSources();
  const [customUrl, setCustomUrl] = useState('');
  const [invalidCustomUrl, setInvalidCustomUrl] = useState(false);

  const add = () => {
    if (addCustom(customUrl)) {
      setCustomUrl('');
      setInvalidCustomUrl(false);
    } else {
      setInvalidCustomUrl(true);
    }
  };

  return (
    <SettingsSection title={t`Price & Token Sources`}>
      <div className='p-3 text-sm text-muted-foreground'>
        <Trans>
          Sources are used in this order. For each token, the first enabled
          source with a price wins and later sources only fill gaps. Names,
          tickers and icons from a token index are shown only where a token has
          none. Refresh Info on a token saves the label from the first enabled
          source that has one.
        </Trans>
      </div>

      {sources.map((source, index) => {
        const builtIn = builtInSource(source.id);
        const name = priceSourceName(source);

        return (
          <div
            key={source.id}
            className='p-3 flex flex-col sm:flex-row sm:items-center justify-between gap-x-4 gap-y-2'
          >
            <div className='space-y-1 min-w-0'>
              <Label className='text-sm font-medium break-all'>
                {index + 1}. {name}
              </Label>
              <div className='text-sm text-muted-foreground break-all'>
                {priceSourceProvides(builtIn)}
                {source.url && <div>{source.url}</div>}
              </div>
            </div>
            <div className='flex items-center gap-1 shrink-0'>
              <Button
                variant='ghost'
                size='icon'
                aria-label={t`Move ${name} up`}
                disabled={index === 0}
                onClick={() => move(source.id, -1)}
              >
                <ArrowUpIcon className='h-4 w-4' />
              </Button>
              <Button
                variant='ghost'
                size='icon'
                aria-label={t`Move ${name} down`}
                disabled={index === sources.length - 1}
                onClick={() => move(source.id, 1)}
              >
                <ArrowDownIcon className='h-4 w-4' />
              </Button>
              {source.url && (
                <Button
                  variant='ghost'
                  size='icon'
                  aria-label={t`Remove ${name}`}
                  onClick={() => remove(source.id)}
                >
                  <TrashIcon className='h-4 w-4' />
                </Button>
              )}
              <Switch
                className='ml-2'
                aria-label={t`Use ${name}`}
                checked={source.enabled}
                onCheckedChange={(enabled) => setEnabled(source.id, enabled)}
              />
            </div>
          </div>
        );
      })}

      <SettingItem
        label={t`Add Token Index`}
        description={t`An https URL serving a token index (version 1)`}
        control={
          <form
            className='flex gap-2'
            onSubmit={(event) => {
              event.preventDefault();
              add();
            }}
          >
            <Input
              type='url'
              className='w-[240px]'
              placeholder='https://'
              aria-label={t`Token index URL`}
              value={customUrl}
              aria-invalid={invalidCustomUrl}
              onChange={(event) => {
                setCustomUrl(event.target.value);
                setInvalidCustomUrl(false);
              }}
            />
            <Button type='submit' variant='outline'>
              <Trans>Add</Trans>
            </Button>
          </form>
        }
      >
        {invalidCustomUrl && (
          <span className='text-sm text-destructive'>
            <Trans>The token index URL must start with https://</Trans>
          </span>
        )}
      </SettingItem>
    </SettingsSection>
  );
}
