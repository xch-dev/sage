import { commands } from '@/bindings';
import Container from '@/components/Container';
import Header from '@/components/Header';
import { ActionBar, Column, Panel } from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import {
  Form,
  FormControl,
  FormDescription,
  FormField,
  FormItem,
  FormLabel,
  FormMessage,
} from '@/components/ui/form';
import { LoadingButton } from '@/components/ui/loading-button';
import { Textarea } from '@/components/ui/textarea';
import { WalletNameField } from '@/components/WalletNameField';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { splitAddresses } from '@/lib/walletKind';
import { fetchState } from '@/state';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { useNavigate } from 'react-router-dom';
import * as z from 'zod';

/** Adds a read-only wallet that watches addresses, without any keys. */
export default function ImportWatchWallet() {
  const navigate = useNavigate();
  const { addError } = useErrors();
  const { setWallet } = useWallet();
  const [pending, setPending] = useState(false);

  const formSchema = z.object({
    name: z.string().trim().min(1),
    addresses: z.string().refine((value) => splitAddresses(value).length > 0, {
      message: t`Enter at least one address`,
    }),
    emoji: z.string().nullable(),
  });

  const form = useForm<z.infer<typeof formSchema>>({
    resolver: zodResolver(formSchema),
    defaultValues: { name: '', addresses: '', emoji: null },
    mode: 'onChange',
  });

  const submit = (values: z.infer<typeof formSchema>) => {
    setPending(true);

    commands
      .importWatchWallet({
        name: values.name,
        addresses: splitAddresses(values.addresses),
        emoji: values.emoji || null,
      })
      .then(async () => {
        await fetchState();
        const data = await commands.getWallet({});
        setWallet(data.wallet);
        navigate('/wallet');
      })
      .catch(addError)
      .finally(() => setPending(false));
  };

  return (
    <SafeAreaView>
      <Header
        title={<Trans>Watch addresses</Trans>}
        back={() => navigate('/add')}
      />
      <Container>
        <Form {...form}>
          <form onSubmit={form.handleSubmit(submit)}>
            <Column>
              <Panel>
                <p className='text-sm text-muted-foreground'>
                  <Trans>
                    A watch-only wallet shows the balances, assets and history
                    of addresses, but can&apos;t spend from them.
                  </Trans>
                </p>
                <FormField
                  control={form.control}
                  name='addresses'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Addresses</Trans>
                      </FormLabel>
                      <FormControl>
                        <Textarea
                          className='h-28 resize-none'
                          autoComplete='off'
                          autoCapitalize='none'
                          autoCorrect='off'
                          spellCheck={false}
                          {...field}
                        />
                      </FormControl>
                      <FormDescription>
                        <Trans>
                          Enter one or more addresses, separated by spaces,
                          commas or new lines. The first one is shown as the
                          receive address. You can add or remove addresses
                          later.
                        </Trans>
                      </FormDescription>
                      <FormMessage />
                    </FormItem>
                  )}
                />
                <WalletNameField />
              </Panel>
              <ActionBar>
                <LoadingButton
                  type='submit'
                  loading={pending}
                  loadingText={t`Adding`}
                  disabled={!form.formState.isValid}
                >
                  <Trans>Add wallet</Trans>
                </LoadingButton>
              </ActionBar>
            </Column>
          </form>
        </Form>
      </Container>
    </SafeAreaView>
  );
}
