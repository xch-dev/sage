import Header from '@/components/Header';
import { ActionBar, Column, Disclosure, Panel } from '@/components/PageLayout';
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
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { LoadingButton } from '@/components/ui/loading-button';
import { Switch } from '@/components/ui/switch';
import { Textarea } from '@/components/ui/textarea';
import { WalletNameField } from '@/components/WalletNameField';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { cleanKey, recognizeKey, RecognizedKey } from '@/lib/walletKey';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Info } from 'lucide-react';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { Link, useNavigate } from 'react-router-dom';
import * as z from 'zod';
import { commands } from '../bindings';
import Container from '../components/Container';
import { fetchState } from '../state';

const MAX_ADDRESSES = 200_000;

export default function ImportWallet() {
  const navigate = useNavigate();

  const { addError } = useErrors();
  const { setWallet } = useWallet();

  const [pending, setPending] = useState(false);
  const [hardened, setHardened] = useState(true);
  const [unhardened, setUnhardened] = useState(true);

  const formSchema = z.object({
    name: z.string().trim().min(1),
    key: z.string().refine((value) => isImportable(recognizeKey(value))),
    addresses: z
      .string()
      .refine(
        (value) => /^\d+$/.test(value.trim()) && Number(value) <= MAX_ADDRESSES,
        { message: t`Enter a whole number up to ${MAX_ADDRESSES}` },
      ),
    emoji: z.string().nullable(),
  });

  const form = useForm<z.infer<typeof formSchema>>({
    resolver: zodResolver(formSchema),
    mode: 'onChange',
    defaultValues: { name: '', key: '', addresses: '5000', emoji: null },
  });

  const recognized = recognizeKey(form.watch('key'));

  const submit = (values: z.infer<typeof formSchema>) => {
    setPending(true);

    commands
      .importWallet({
        name: values.name,
        key: cleanKey(values.key),
        derivation_index: parseInt(values.addresses),
        hardened,
        unhardened,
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
        title={<Trans>Add from a seed phrase or key</Trans>}
        back={() => navigate('/add')}
      />
      <Container>
        <Form {...form}>
          <form onSubmit={form.handleSubmit(submit)}>
            <Column>
              <Panel>
                <FormField
                  control={form.control}
                  name='key'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel className='text-foreground'>
                        <Trans>Seed phrase, private key or public key</Trans>
                      </FormLabel>
                      <FormControl>
                        <Textarea
                          className='h-28 resize-none'
                          autoComplete='off'
                          autoCapitalize='none'
                          autoCorrect='off'
                          spellCheck={false}
                          {...field}
                          aria-invalid={undefined}
                        />
                      </FormControl>
                      <FormDescription
                        className='flex min-h-5 items-start gap-1.5 text-sm'
                        role='status'
                      >
                        <KeyRecognition recognized={recognized} />
                      </FormDescription>
                    </FormItem>
                  )}
                />
                <WalletNameField />
              </Panel>

              <Disclosure
                label={
                  <Trans>
                    Advanced: how many addresses to check, key types
                  </Trans>
                }
              >
                <FormField
                  control={form.control}
                  name='addresses'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Addresses to check</Trans>
                      </FormLabel>
                      <FormControl>
                        <Input required inputMode='numeric' {...field} />
                      </FormControl>
                      <FormDescription>
                        <Trans>
                          How many addresses of each key type to look for funds
                          on at first. Older wallets with hardened keys or gaps
                          between used addresses may need more.
                        </Trans>
                      </FormDescription>
                      <FormMessage />
                    </FormItem>
                  )}
                />
                <div className='flex items-center justify-between gap-4'>
                  <Label htmlFor='unhardened'>
                    <Trans>Unhardened Keys</Trans>
                  </Label>
                  <Switch
                    id='unhardened'
                    checked={unhardened}
                    onCheckedChange={setUnhardened}
                  />
                </div>
                <div className='flex items-center justify-between gap-4'>
                  <Label htmlFor='hardened'>
                    <Trans>Hardened Keys</Trans>
                  </Label>
                  <Switch
                    id='hardened'
                    checked={hardened}
                    onCheckedChange={setHardened}
                  />
                </div>
              </Disclosure>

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

function isImportable(recognized: RecognizedKey | null): boolean {
  return (
    recognized?.type === 'seed_phrase' ||
    recognized?.type === 'private_key' ||
    recognized?.type === 'public_key'
  );
}

/** What was pasted, or what's missing from it. */
function KeyRecognition({ recognized }: { recognized: RecognizedKey | null }) {
  if (recognized === null) {
    return <Trans>Words should be separated by spaces.</Trans>;
  }

  const Icon = isImportable(recognized) ? Check : Info;

  return (
    <>
      <Icon className='mt-0.5 h-4 w-4 shrink-0' aria-hidden='true' />
      <span className={isImportable(recognized) ? 'text-foreground' : ''}>
        <KeyDescription recognized={recognized} />
      </span>
    </>
  );
}

function KeyDescription({ recognized }: { recognized: RecognizedKey }) {
  switch (recognized.type) {
    case 'seed_phrase': {
      const words = recognized.words;
      return <Trans>{words}-word seed phrase</Trans>;
    }
    case 'private_key':
      return <Trans>Private key</Trans>;
    case 'public_key':
      return (
        <Trans>
          Public key. This makes a cold wallet, which can&apos;t sign
          transactions.
        </Trans>
      );
    case 'words': {
      const count = recognized.count;
      return <Trans>{count} words so far. A seed phrase has 12 or 24.</Trans>;
    }
    case 'address':
      return (
        <Trans>
          This is an address.{' '}
          <Link to='/import/addresses' className='underline'>
            Watch it instead
          </Link>
        </Trans>
      );
    case 'unknown':
      return <Trans>This isn&apos;t a seed phrase or a key yet.</Trans>;
  }
}
