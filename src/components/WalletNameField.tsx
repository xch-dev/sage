import { EmojiPicker } from '@/components/EmojiPicker';
import { Button } from '@/components/ui/button';
import {
  FormControl,
  FormField,
  FormItem,
  FormLabel,
  FormMessage,
} from '@/components/ui/form';
import { Input } from '@/components/ui/input';
import { WalletEmoji } from '@/components/WalletEmoji';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { X } from 'lucide-react';
import { useFormContext } from 'react-hook-form';

/** The name and optional emoji of a wallet that's being added, for forms with these fields. */
export interface WalletNameValues {
  name: string;
  emoji: string | null;
}

export function WalletNameField() {
  const { control } = useFormContext<WalletNameValues>();

  return (
    <FormField
      control={control}
      name='name'
      render={({ field }) => (
        <FormItem>
          <FormLabel>
            <Trans>Name</Trans>
          </FormLabel>
          <div className='flex gap-2'>
            <WalletEmojiButton />
            <FormControl>
              <Input required autoComplete='off' {...field} />
            </FormControl>
          </div>
          <FormMessage />
        </FormItem>
      )}
    />
  );
}

function WalletEmojiButton() {
  const { control } = useFormContext<WalletNameValues>();

  return (
    <FormField
      control={control}
      name='emoji'
      render={({ field }) => {
        const emoji = field.value ?? '';
        return (
          <>
            <EmojiPicker value={field.value} onChange={field.onChange}>
              <Button
                type='button'
                variant='outline'
                size='icon'
                className='shrink-0'
                title={t`Choose an emoji (optional)`}
                aria-label={
                  emoji
                    ? t`Change emoji, now ${emoji}`
                    : t`Choose an emoji (optional)`
                }
              >
                <WalletEmoji emoji={field.value} />
              </Button>
            </EmojiPicker>
            {field.value && (
              <Button
                type='button'
                variant='ghost'
                size='icon'
                className='shrink-0'
                title={t`Remove emoji`}
                aria-label={t`Remove emoji`}
                onClick={() => field.onChange(null)}
              >
                <X className='h-4 w-4' aria-hidden='true' />
              </Button>
            )}
          </>
        );
      }}
    />
  );
}
