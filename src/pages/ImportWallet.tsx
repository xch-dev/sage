import Header from '@/components/Header';
import {
  ActionBar,
  Column,
  Disclosure,
  Panel,
  SwitchRow,
} from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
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
import { LoadingButton } from '@/components/ui/loading-button';
import { Textarea } from '@/components/ui/textarea';
import { WalletNameField } from '@/components/WalletNameField';
import { useAddWallet } from '@/hooks/useAddWallet';
import { isCurrentKey } from '@/lib/vaults';
import { cleanKey, recognizeKey, RecognizedKey } from '@/lib/walletKey';
import { zodResolver } from '@hookform/resolvers/zod';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Info } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useForm } from 'react-hook-form';
import { Link, useNavigate } from 'react-router-dom';
import * as z from 'zod';
import { commands } from '../bindings';
import Container from '../components/Container';
import type { ImportVaultLocationState } from './ImportVault';

const MAX_ADDRESSES = 200_000;

/** Looking for a vault shouldn't hold up an ordinary import for long. */
const VAULT_CHECK_SECONDS = 10;

export default function ImportWallet() {
  const navigate = useNavigate();

  const { addWallet, pending } = useAddWallet();
  const [isChecking, setIsChecking] = useState(false);
  const [isVaultFound, setIsVaultFound] = useState(false);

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

  const isOpen = useRef(false);
  useEffect(() => {
    isOpen.current = true;
    return () => {
      isOpen.current = false;
    };
  }, []);

  const submit = async (values: z.infer<typeof formSchema>) => {
    setIsChecking(true);
    const isVaultKey = await recoversVault(values.key);
    // Nothing should be added after the user went back.
    if (!isOpen.current) return;
    setIsChecking(false);

    if (isVaultKey) {
      setIsVaultFound(true);
    } else {
      add(values);
    }
  };

  const add = (values: z.infer<typeof formSchema>) => {
    addWallet(
      commands.importWallet({
        name: values.name,
        key: cleanKey(values.key),
        derivation_index: parseInt(values.addresses),
        hardened,
        unhardened,
        emoji: values.emoji || null,
      }),
    );
  };

  return (
    <SafeAreaView>
      <Header
        title={<Trans>Import Wallet</Trans>}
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
                        <Trans>Seed Phrase, Private Key, or Public Key</Trans>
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

              <Disclosure label={<Trans>Advanced</Trans>}>
                <FormField
                  control={form.control}
                  name='addresses'
                  render={({ field }) => (
                    <FormItem>
                      <FormLabel>
                        <Trans>Addresses to Check</Trans>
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
                <SwitchRow
                  label={<Trans>Unhardened Keys</Trans>}
                  checked={unhardened}
                  onChange={setUnhardened}
                />
                <SwitchRow
                  label={<Trans>Hardened Keys</Trans>}
                  checked={hardened}
                  onChange={setHardened}
                />
              </Disclosure>

              <ActionBar>
                <LoadingButton
                  type='submit'
                  loading={pending || isChecking}
                  loadingText={isChecking ? t`Checking` : t`Adding`}
                  disabled={!form.formState.isValid}
                >
                  <Trans>Add Wallet</Trans>
                </LoadingButton>
              </ActionBar>
            </Column>
          </form>
        </Form>
      </Container>

      <Dialog open={isVaultFound} onOpenChange={setIsVaultFound}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>These words recover a vault</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                They&apos;re a vault&apos;s recovery key. As a wallet of their
                own, they most likely have nothing on them.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter className='gap-2'>
            <Button
              variant='outline'
              onClick={() => {
                setIsVaultFound(false);
                add(form.getValues());
              }}
            >
              <Trans>Add as a Wallet Anyway</Trans>
            </Button>
            <Button
              onClick={() => {
                const { key, name, emoji } = form.getValues();
                navigate('/import/vault', {
                  state: {
                    query: cleanKey(key),
                    name: { name, emoji },
                  } satisfies ImportVaultLocationState,
                });
              }}
            >
              <Trans>Add the Vault</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </SafeAreaView>
  );
}

/** Whether these words are a vault's recovery key. If that can't be told in time, it's taken as a no. */
async function recoversVault(key: string): Promise<boolean> {
  const recognized = recognizeKey(key);
  if (recognized?.type !== 'seed_phrase' || recognized.words !== 24) {
    return false;
  }

  const check = commands
    .findVaults({ query: cleanKey(key), time_limit: VAULT_CHECK_SECONDS })
    .then(({ vaults }) => vaults.some((vault) => isCurrentKey(vault.key_role)))
    .catch((error) => {
      console.error('Failed to check whether the words recover a vault', error);
      return false;
    });
  const timeout = new Promise<boolean>((resolve) => {
    setTimeout(() => resolve(false), VAULT_CHECK_SECONDS * 1000);
  });

  return Promise.race([check, timeout]);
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
