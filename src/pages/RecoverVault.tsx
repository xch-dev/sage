import {
  commands,
  StartVaultRecovery,
  VaultInfo,
  VaultSetup,
} from '@/bindings';
import { ActionBar, Disclosure, Panel } from '@/components/PageLayout';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { LoadingButton } from '@/components/ui/loading-button';
import {
  EverydayKeysField,
  NEW_EVERYDAY_KEY,
} from '@/components/vaults/EverydayKeysField';
import { VaultPaymentParams, useVaultPayment } from '@/hooks/useVaultPayment';
import { VaultPage } from '@/components/vaults/VaultPage';
import { VaultPaymentPanel } from '@/components/vaults/VaultPaymentPanel';
import { WordsField } from '@/components/vaults/WordsField';
import { useVault } from '@/contexts/VaultContext';
import { useAttachVaultKey } from '@/hooks/useAttachVaultKey';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { formatWait, isChangingVault, isPossibleKey } from '@/lib/vaults';
import { cleanKey } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Info, LifeBuoy, LucideIcon, PenLine } from 'lucide-react';
import { ReactNode, useState } from 'react';
import { useNavigate } from 'react-router-dom';

const canStart = (vault: VaultInfo) =>
  vault.state === 'active' && vault.setup !== null && !isChangingVault(vault);

/** Starts replacing the open vault's everyday key with its recovery key. */
export function RecoverVault() {
  const navigate = useNavigate();
  const { vault } = useVault();
  const back = () => navigate('/keys');

  return (
    <VaultPage
      title={<Trans>Recover this vault</Trans>}
      onBack={back}
      isPossible={vault !== null && canStart(vault)}
    >
      {vault?.setup && <RecoveryForm setup={vault.setup} onBack={back} />}
    </VaultPage>
  );
}

function RecoveryForm({
  setup,
  onBack,
}: {
  setup: VaultSetup;
  onBack: () => void;
}) {
  const navigate = useNavigate();
  const { refreshVault } = useVault();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { attach, pending: attaching } = useAttachVaultKey();
  const { recovery } = setup;
  const inSage = recovery.keys.filter((key) => key.fingerprint !== null).length;

  const [useCopy, setUseCopy] = useState(recovery.can_sign);
  // Sage adds the keys that it has, so only the others have to be entered.
  const missing = Math.max(1, recovery.threshold - inSage);
  const [words, setWords] = useState<string[]>(() =>
    Array.from({ length: missing }, () => ''),
  );
  const [everyday, setEveryday] = useState(NEW_EVERYDAY_KEY);
  const [pending, setPending] = useState(false);

  const isComplete = useCopy || words.every(isPossibleKey);
  const recovery_keys = useCopy ? null : words.map(cleanKey);

  const request = (params: VaultPaymentParams): StartVaultRecovery => ({
    recovery_keys,
    everyday_keys: everyday.keys,
    everyday_threshold: everyday.threshold,
    ...params,
  });

  const payment = useVaultPayment({
    canVaultPay: false,
    key: isComplete ? JSON.stringify([recovery_keys, everyday]) : null,
    request: (params) => commands.startVaultRecovery(request(params)),
  });
  const wait = formatWait(setup.recovery_wait);
  const isEverydayKey = payment.cost.errorKind === 'vault_everyday_key';

  const start = async () => {
    const { confirmed } = payment;
    if (!confirmed || !(await promptIfEnabled())) return;
    setPending(true);

    try {
      await commands.startVaultRecovery(
        request({ ...confirmed, auto_submit: true }),
      );
      navigate('/wallet');
      void refreshVault();
    } catch (error) {
      addError(toCustomError(error));
    } finally {
      setPending(false);
    }
  };

  const useAsEverydayKey = async () => {
    try {
      // Only one of them may be the everyday key, and adding the others does no harm.
      for (const key of words.map(cleanKey)) await attach(key);
      navigate('/wallet');
    } catch (error) {
      addError(toCustomError(error));
    }
  };

  return (
    <>
      <Panel title={<Trans>What happens</Trans>}>
        <ol className='space-y-2 text-sm'>
          <Step number={1}>
            <Trans>Sage makes a new everyday key.</Trans>
          </Step>
          <Step number={2}>
            <Trans>
              You wait {wait}. The vault can receive, but you can&apos;t send
              from it.
            </Trans>
          </Step>
          <Step number={3}>
            <Trans>
              You finish the recovery, and the new key takes over. Your address
              and funds stay where they are.
            </Trans>
          </Step>
        </ol>
        {setup.everyday.can_sign && (
          <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
            <Trans>
              Sage has this vault&apos;s everyday key, so you don&apos;t need to
              recover. Change keys is faster and has no wait.
            </Trans>
          </p>
        )}
      </Panel>
      <Panel title={<Trans>Recovery key</Trans>}>
        {recovery.can_sign && (
          <div role='radiogroup' className='space-y-2'>
            <Choice
              icon={LifeBuoy}
              isSelected={useCopy}
              title={<Trans>Use the copy in Sage</Trans>}
              description={<Trans>Matches this vault</Trans>}
              onSelect={() => setUseCopy(true)}
            />
            <Choice
              icon={PenLine}
              isSelected={!useCopy}
              title={<Trans>Type the 24 words</Trans>}
              description={<Trans>From your written copy</Trans>}
              onSelect={() => setUseCopy(false)}
            />
          </div>
        )}
        {!useCopy &&
          words.map((value, index) => {
            const number = index + 1;
            return (
              <WordsField
                // eslint-disable-next-line react/no-array-index-key
                key={index}
                label={
                  words.length > 1 ? (
                    <Trans>Words of recovery key {number}</Trans>
                  ) : (
                    <Trans>Your 24 recovery words</Trans>
                  )
                }
                value={value}
                onChange={(value) =>
                  setWords(words.map((old, i) => (i === index ? value : old)))
                }
              />
            );
          })}
      </Panel>
      {isEverydayKey ? (
        <Alert>
          <Info className='h-4 w-4' />
          <AlertTitle>
            <Trans>That&apos;s your everyday key</Trans>
          </AlertTitle>
          <AlertDescription>
            <p>
              <Trans>
                You don&apos;t need to recover. Add it to Sage, and you can use
                the vault right away.
              </Trans>
            </p>
            <LoadingButton
              className='mt-3'
              loading={attaching}
              loadingText={t`Adding`}
              onClick={useAsEverydayKey}
            >
              <Trans>Use it in Sage</Trans>
            </LoadingButton>
          </AlertDescription>
        </Alert>
      ) : (
        <>
          <Disclosure
            label={
              <Trans>Advanced: existing keys, several everyday keys</Trans>
            }
          >
            <EverydayKeysField
              value={everyday}
              onChange={setEveryday}
              wallets={payment.wallets}
            />
          </Disclosure>
          <VaultPaymentPanel payment={payment} />
          <ActionBar>
            <Button variant='outline' disabled={pending} onClick={onBack}>
              <Trans>Cancel</Trans>
            </Button>
            <LoadingButton
              loading={pending}
              loadingText={t`Starting`}
              disabled={!payment.confirmed}
              onClick={start}
            >
              <Trans>Start recovery</Trans>
            </LoadingButton>
          </ActionBar>
        </>
      )}
    </>
  );
}

function Step({
  number,
  children,
}: React.PropsWithChildren<{ number: number }>) {
  return (
    <li className='flex gap-3'>
      <span
        aria-hidden='true'
        className='flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-muted text-xs'
      >
        {number}
      </span>
      <span>{children}</span>
    </li>
  );
}

/** One of several options, of which one is always picked. */
function Choice({
  icon: Icon,
  title,
  description,
  isSelected,
  onSelect,
}: {
  icon: LucideIcon;
  title: ReactNode;
  description: ReactNode;
  isSelected: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type='button'
      role='radio'
      aria-checked={isSelected}
      onClick={onSelect}
      className={`flex w-full items-center gap-3 rounded-lg border p-3 text-left text-sm focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring ${isSelected ? 'border-primary bg-accent text-accent-foreground' : 'hover:bg-accent hover:text-accent-foreground'}`}
    >
      <Icon className='h-4 w-4 shrink-0' aria-hidden='true' />
      <span className='min-w-0 flex-1'>
        <span className='block font-medium'>{title}</span>
        <span className='block text-muted-foreground'>{description}</span>
      </span>
      {isSelected && <Check className='h-4 w-4 shrink-0' aria-hidden='true' />}
    </button>
  );
}
