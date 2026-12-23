import { commands, FoundVault, VaultKeyRole } from '@/bindings';
import Container from '@/components/Container';
import Header from '@/components/Header';
import {
  ActionBar,
  ChoiceRow,
  Column,
  DetailLine,
  Panel,
} from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Form } from '@/components/ui/form';
import { Label } from '@/components/ui/label';
import { LoadingButton } from '@/components/ui/loading-button';
import { Textarea } from '@/components/ui/textarea';
import { UnitAmount } from '@/components/vaults/VaultCostPanel';
import { WordsField } from '@/components/vaults/WordsField';
import {
  WalletNameField,
  WalletNameValues,
} from '@/components/WalletNameField';
import { useAddWallet } from '@/hooks/useAddWallet';
import { useErrors } from '@/hooks/useErrors';
import { useStepFocus } from '@/hooks/useStepFocus';
import { toCustomError } from '@/lib/errors';
import { formatTimestamp } from '@/lib/utils';
import {
  cleanVaultQuery,
  describeKeys,
  formatWait,
  isCurrentKey,
  isPossibleKey,
  recognizeVaultQuery,
  VaultQuery,
} from '@/lib/vaults';
import { cleanKey } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, FileUp, Info, TriangleAlert, Vault } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { useForm } from 'react-hook-form';
import { useLocation, useNavigate } from 'react-router-dom';

interface SearchResult {
  query: string;
  vaults: FoundVault[];
  isComplete: boolean;
}

/** What to look for right away, such as words that were typed into the ordinary import. */
export interface ImportVaultLocationState {
  query?: string;
  /** The name that was typed there as well. */
  name?: WalletNameValues;
}

/** Finds a vault on chain, by what the user has of it, and adds it as a wallet. */
export default function ImportVault() {
  const navigate = useNavigate();
  const location = useLocation();
  const { addError } = useErrors();
  const { query: initialQuery, name: initialName } = (location.state ??
    {}) as ImportVaultLocationState;
  // This goes away with the words.
  const name = useRef(initialName ?? { name: '', emoji: null }).current;

  const [input, setInput] = useState(initialQuery ?? '');
  const [isSearching, setIsSearching] = useState(false);
  const [result, setResult] = useState<SearchResult | null>(null);
  const [selected, setSelected] = useState<FoundVault | null>(null);
  const searchId = useRef(0);

  const search = async (input: string) => {
    const query = cleanVaultQuery(input);
    const id = ++searchId.current;
    setIsSearching(true);
    setResult(null);

    try {
      const { vaults, is_complete } = await commands.findVaults({ query });
      if (id !== searchId.current) return;
      setResult({ query, vaults, isComplete: is_complete });
      if (vaults.length === 1 && is_complete) setSelected(vaults[0]);
    } catch (cause) {
      if (id !== searchId.current) return;
      const error = toCustomError(cause);
      if (error.kind === 'not_found') {
        setResult({ query, vaults: [], isComplete: true });
      } else {
        addError(error);
      }
    } finally {
      if (id === searchId.current) setIsSearching(false);
    }
  };

  const change = (input: string) => {
    // What's being looked for isn't what's shown anymore.
    searchId.current++;
    setIsSearching(false);
    setResult(null);
    setInput(input);
  };

  const hasSearched = useRef(false);
  useEffect(() => {
    if (!initialQuery || hasSearched.current) return;
    hasSearched.current = true;
    void search(initialQuery);
    // The words shouldn't stay in the browser's history.
    navigate('.', { replace: true, state: null });
  });

  const goBack = () => {
    if (selected) {
      setSelected(null);
    } else {
      navigate('/add');
    }
  };

  return (
    <SafeAreaView>
      <Header title={<Trans>Add Vault</Trans>} back={goBack} />
      <Container>
        <Column>
          {selected && result ? (
            <FoundVaultForm
              key={selected.launcher_id}
              vault={selected}
              query={result.query}
              name={name}
            />
          ) : (
            <>
              <SearchForm
                input={input}
                onChange={change}
                onSearch={search}
                isSearching={isSearching}
              />
              {result && (
                <SearchResults result={result} onSelect={setSelected} />
              )}
            </>
          )}
        </Column>
      </Container>
    </SafeAreaView>
  );
}

function SearchForm({
  input,
  onChange,
  onSearch,
  isSearching,
}: {
  input: string;
  onChange: (input: string) => void;
  onSearch: (input: string) => void;
  isSearching: boolean;
}) {
  const id = useId();
  const { addError } = useErrors();
  const fileInput = useRef<HTMLInputElement>(null);
  const recognized = recognizeVaultQuery(input);
  const canSearch =
    recognized !== null &&
    recognized.type !== 'some_words' &&
    recognized.type !== 'unknown';

  const openFile = async (event: React.ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    // Picking the same file twice should still do something.
    event.target.value = '';
    if (!file) return;

    try {
      const contents = await file.text();
      onChange(contents);
      onSearch(contents);
    } catch (error) {
      addError(toCustomError(error));
    }
  };

  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (canSearch) onSearch(input);
      }}
      className='space-y-4'
    >
      <Panel>
        <div className='space-y-1.5'>
          <Label htmlFor={id}>
            <Trans>Recovery Words, Vault ID, or Address</Trans>
          </Label>
          <Textarea
            id={id}
            className='h-28 resize-none'
            autoComplete='off'
            autoCapitalize='none'
            autoCorrect='off'
            spellCheck={false}
            value={input}
            onChange={(event) => onChange(event.target.value)}
            aria-describedby={`${id}-description`}
          />
          <p
            id={`${id}-description`}
            role='status'
            className='min-h-5 text-sm text-muted-foreground'
          >
            <QueryDescription recognized={recognized} />
          </p>
        </div>
        <div
          className='flex items-center gap-3 text-sm text-muted-foreground'
          aria-hidden='true'
        >
          <div className='h-px flex-1 bg-border' />
          <Trans>or</Trans>
          <div className='h-px flex-1 bg-border' />
        </div>
        <input
          ref={fileInput}
          type='file'
          accept='.json,application/json'
          className='hidden'
          aria-label={t`Recovery Kit File`}
          onChange={openFile}
        />
        <Button
          type='button'
          variant='outline'
          className='h-11 w-full'
          onClick={() => fileInput.current?.click()}
        >
          <FileUp className='mr-2 h-4 w-4' aria-hidden='true' />
          <Trans>Open Recovery Kit File</Trans>
        </Button>
      </Panel>
      <ActionBar>
        <LoadingButton
          type='submit'
          loading={isSearching}
          loadingText={t`Looking`}
          disabled={!canSearch}
        >
          <Trans>Find Vault</Trans>
        </LoadingButton>
      </ActionBar>
    </form>
  );
}

function QueryDescription({ recognized }: { recognized: VaultQuery | null }) {
  switch (recognized?.type) {
    case undefined:
      return (
        <Trans>
          The 24 words of its recovery key are enough. So is a vault ID, which
          starts with vault1.
        </Trans>
      );
    case 'words':
      return <Trans>24 words. They aren&apos;t saved while you search.</Trans>;
    case 'vault_id':
      return <Trans>Vault ID</Trans>;
    case 'launcher_id':
      return <Trans>Launcher ID</Trans>;
    case 'address':
      return (
        <Trans>
          Address. This only works once the vault has sent something from it.
        </Trans>
      );
    case 'recovery_kit':
      return <Trans>Recovery Kit</Trans>;
    case 'some_words': {
      const count = recognized.count;
      return <Trans>{count} words so far. A recovery key has 24.</Trans>;
    }
    case 'unknown':
      return (
        <Trans>
          This isn&apos;t anything that a vault can be found by yet.
        </Trans>
      );
  }
}

function SearchResults({
  result: { query, vaults, isComplete },
  onSelect,
}: {
  result: SearchResult;
  onSelect: (vault: FoundVault) => void;
}) {
  const type = recognizeVaultQuery(query)?.type;

  return (
    <>
      {vaults.length > 0 && (
        <Panel
          title={
            vaults.length === 1 ? (
              <Trans>Found a Vault</Trans>
            ) : (
              <Trans>These words belong to several vaults</Trans>
            )
          }
        >
          {vaults.map((vault) => (
            <ChoiceRow
              key={vault.launcher_id}
              icon={Vault}
              title={<UnitAmount amount={vault.balance} />}
              description={<VaultSummary vault={vault} />}
              onClick={() => onSelect(vault)}
            />
          ))}
        </Panel>
      )}
      {!isComplete ? (
        <Alert variant='warning'>
          <TriangleAlert className='h-4 w-4' />
          <AlertTitle>
            {vaults.length > 0 ? (
              <Trans>There may be more vaults</Trans>
            ) : (
              <Trans>Sage couldn&apos;t check everything</Trans>
            )}
          </AlertTitle>
          <AlertDescription>
            <Trans>
              The network didn&apos;t answer everything in time. Try again, or
              use the vault ID or the recovery kit.
            </Trans>
          </AlertDescription>
        </Alert>
      ) : (
        vaults.length === 0 && (
          <Alert>
            <Info className='h-4 w-4' />
            <AlertTitle>
              {type === 'address' ? (
                <Trans>Can&apos;t find it by address</Trans>
              ) : (
                <Trans>No vault was found</Trans>
              )}
            </AlertTitle>
            <AlertDescription>
              {type === 'address' ? (
                <Trans>
                  That only works once the vault has sent something from the
                  address. Use the recovery words, the vault ID, or the recovery
                  kit instead.
                </Trans>
              ) : type === 'words' ? (
                <Trans>
                  Vaults that other apps made can&apos;t always be found by
                  their words alone. Use the vault ID, an address that it has
                  sent from, or the recovery kit instead. You can enter the
                  words after that.
                </Trans>
              ) : (
                <Trans>
                  Nothing on this network has that ID. Check that you copied all
                  of it.
                </Trans>
              )}
            </AlertDescription>
          </Alert>
        )
      )}
    </>
  );
}

/** What tells several vaults with the same recovery key apart. */
function VaultSummary({ vault }: { vault: FoundVault }) {
  const created = vault.created_at ? formatDate(vault.created_at) : null;
  const used = vault.last_used_at ? formatDate(vault.last_used_at) : null;

  return (
    <>
      {vault.key_role === 'former_recovery' && (
        <span className='block text-foreground'>
          <Trans>These words no longer recover this vault</Trans>
        </span>
      )}
      {created && (
        <span className='block'>
          <Trans>Created {created}</Trans>
        </span>
      )}
      {used && (
        <span className='block'>
          <Trans>Last used {used}</Trans>
        </span>
      )}
      <span className='block font-mono text-xs break-all'>
        {vault.vault_id}
      </span>
    </>
  );
}

const formatDate = (timestamp: number) =>
  formatTimestamp(timestamp, 'medium', 'short');

/** The vault that was found, and which keys Sage would have for it. */
function FoundVaultForm({
  vault,
  query,
  name,
}: {
  vault: FoundVault;
  query: string;
  name: WalletNameValues;
}) {
  const headingRef = useStepFocus(0);
  const { addWallet, pending } = useAddWallet();
  const [enteredKey, setEnteredKey] = useState('');
  const form = useForm<WalletNameValues>({
    defaultValues: name,
  });

  useEffect(() => headingRef.current?.focus(), [headingRef]);

  const queryType = recognizeVaultQuery(query)?.type;
  const { setup, recovery } = vault;
  const isQueryKey = queryType === 'words' && isCurrentKey(vault.key_role);
  // If several keys have to sign, it isn't known whether this is one that Sage already has.
  const canSign =
    setup?.everyday.can_sign ||
    (isQueryKey &&
      vault.key_role === 'everyday' &&
      setup?.everyday.threshold === 1);
  const hasEnteredKey = enteredKey.trim() !== '';

  const add = ({ name, emoji }: WalletNameValues) =>
    addWallet(
      commands.importVault({
        name: name.trim(),
        vault_id: vault.vault_id,
        recovery_kit: queryType === 'recovery_kit' ? query : null,
        key: isQueryKey ? query : cleanKey(enteredKey) || null,
        login: true,
        emoji: emoji || null,
      }),
    );

  if (vault.fingerprint !== null) {
    const { fingerprint } = vault;
    return (
      <Panel ref={headingRef} title={<Trans>You already have it</Trans>}>
        <p className='text-sm text-muted-foreground'>
          <Trans>
            This vault is one of your wallets in Sage. You can add keys to it
            under Keys &amp; Recovery.
          </Trans>
        </p>
        <ActionBar>
          <LoadingButton
            loading={pending}
            loadingText={t`Opening`}
            onClick={() => addWallet(commands.login({ fingerprint }))}
          >
            <Trans>Open It</Trans>
          </LoadingButton>
        </ActionBar>
      </Panel>
    );
  }

  return (
    <Form {...form}>
      <form onSubmit={form.handleSubmit(add)} className='space-y-4'>
        <Panel
          ref={headingRef}
          title={
            <span className='flex items-center gap-2'>
              <Check className='h-4 w-4' aria-hidden='true' />
              <Trans>Found the Vault</Trans>
            </span>
          }
        >
          <DetailLine label={<Trans>Balance</Trans>}>
            <UnitAmount amount={vault.balance} />
          </DetailLine>
          {setup ? (
            <>
              <DetailLine label={<Trans>Everyday Key</Trans>}>
                {describeKeys(setup.everyday)}
              </DetailLine>
              <DetailLine label={<Trans>Recovery Key</Trans>}>
                {describeKeys(setup.recovery)}
              </DetailLine>
              <DetailLine label={<Trans>Recovery Wait</Trans>}>
                {formatWait(setup.recovery_wait)}
              </DetailLine>
            </>
          ) : (
            <p className='text-sm text-muted-foreground'>
              <Trans>
                Sage doesn&apos;t recognize how this vault is set up. You can
                see its balance, but not send from it. If you have its recovery
                kit, open that instead.
              </Trans>
            </p>
          )}
          {vault.created_at && (
            <DetailLine label={<Trans>Created</Trans>}>
              {formatDate(vault.created_at)}
            </DetailLine>
          )}
          <DetailLine label={<Trans>Vault ID</Trans>}>
            <span className='font-mono text-xs break-all'>
              {vault.vault_id}
            </span>
          </DetailLine>
        </Panel>
        {vault.state === 'closed' && (
          <Alert variant='warning'>
            <TriangleAlert className='h-4 w-4' />
            <AlertTitle>
              <Trans>This vault was closed</Trans>
            </AlertTitle>
            <AlertDescription>
              <Trans>
                It was ended for good with another app, so nothing that&apos;s
                left at its address can be moved.
              </Trans>
            </AlertDescription>
          </Alert>
        )}
        {recovery && (
          <Alert variant='warning'>
            <TriangleAlert className='h-4 w-4' />
            <AlertTitle>
              <Trans>This vault is being recovered</Trans>
            </AlertTitle>
            <AlertDescription>
              {vault.key_role === 'replaced_recovery' ? (
                <Trans>
                  Once that finishes, these words no longer recover it, since
                  the recovery changes the recovery key too.
                </Trans>
              ) : (
                <Trans>
                  Add it to see how far that is, and what you can do about it.
                </Trans>
              )}
            </AlertDescription>
          </Alert>
        )}
        {isQueryKey || canSign ? (
          <KeyRoleNote
            role={canSign ? 'everyday' : vault.key_role}
            canSign={canSign}
            threshold={setup?.everyday.threshold ?? 1}
            isKept={isQueryKey}
            isUsable={vault.state === 'active'}
          />
        ) : (
          vault.state !== 'closed' && (
            <Panel title={<Trans>Do you have a key for it?</Trans>}>
              {vault.key_role === 'former_recovery' && (
                <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
                  <Trans>
                    These words no longer recover this vault, because its
                    recovery key was changed.
                  </Trans>
                </p>
              )}
              <p className='text-sm text-muted-foreground'>
                <Trans>
                  The recovery key&apos;s 24 words let you recover the vault to
                  a new key in Sage. Without a key, you can only see its balance
                  and address. Sage keeps the words on this device. You can also
                  add them later.
                </Trans>
              </p>
              <WordsField
                label={<Trans>Recovery or Everyday Key (Optional)</Trans>}
                value={enteredKey}
                onChange={setEnteredKey}
              />
            </Panel>
          )
        )}
        <Panel title={<Trans>Name It</Trans>}>
          <WalletNameField />
        </Panel>
        <ActionBar>
          <LoadingButton
            type='submit'
            loading={pending}
            loadingText={t`Adding`}
            disabled={
              !form.watch('name').trim() ||
              (hasEnteredKey && !isPossibleKey(enteredKey))
            }
          >
            {canSign || isQueryKey || hasEnteredKey ? (
              <Trans>Add Vault</Trans>
            ) : (
              <Trans>Add Without a Key</Trans>
            )}
          </LoadingButton>
        </ActionBar>
      </form>
    </Form>
  );
}

/** What the key that the vault was found with is good for. */
function KeyRoleNote({
  role,
  canSign,
  threshold,
  isKept,
  isUsable,
}: {
  role: VaultKeyRole | null;
  canSign: boolean;
  /** How many everyday keys have to sign. */
  threshold: number;
  /** Whether adding the vault saves the words that it was found with. */
  isKept: boolean;
  /** Whether the key can do anything right away, which it can't while the vault is being recovered. */
  isUsable: boolean;
}) {
  if (!isUsable && !isKept) return null;

  return (
    <Alert>
      <Info className='h-4 w-4' />
      <AlertTitle>
        {canSign ? (
          <Trans>You have its everyday key</Trans>
        ) : role === 'everyday' ? (
          <Trans>You have one of its everyday keys</Trans>
        ) : (
          <Trans>You have its recovery key</Trans>
        )}
      </AlertTitle>
      <AlertDescription>
        {!isUsable ? null : canSign ? (
          <Trans>You can send from it as soon as it&apos;s added.</Trans>
        ) : role === 'everyday' ? (
          <Trans>
            Sending from it takes {threshold} of them. You can add the others
            under Keys &amp; Recovery.
          </Trans>
        ) : (
          <Trans>
            You can see the vault right away, and recover it to a new everyday
            key once it&apos;s added.
          </Trans>
        )}{' '}
        {isKept && <Trans>Sage keeps these words on this device.</Trans>}
      </AlertDescription>
    </Alert>
  );
}
