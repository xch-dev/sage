import { offersEnabled } from '@/lib/features';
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
  CustodyKeysField,
  NEW_CUSTODY_KEY,
} from '@/components/vaults/CustodyKeysField';
import { RecoveryWordsFields } from '@/components/vaults/RecoveryWordsFields';
import { VaultPage } from '@/components/vaults/VaultPage';
import { VaultPaymentPanel } from '@/components/vaults/VaultPaymentPanel';
import { useVault } from '@/contexts/VaultContext';
import { useAttachVaultKey } from '@/hooks/useAttachVaultKey';
import { useErrors } from '@/hooks/useErrors';
import { useOpenVaultOffers } from '@/hooks/useOpenVaultOffers';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { useVaultSubmit, VaultSubmission } from '@/hooks/useVaultSubmit';
import { toCustomError } from '@/lib/errors';
import {
  countMissingKeys,
  formatWait,
  isChangingVault,
  isPossibleKey,
} from '@/lib/vaults';
import { cleanKey } from '@/lib/walletKey';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Check, Info, LifeBuoy, LucideIcon, PenLine } from 'lucide-react';
import { ReactNode, useState } from 'react';
import { useNavigate } from 'react-router-dom';

const canStart = (vault: VaultInfo) =>
  vault.state === 'active' && vault.setup !== null && !isChangingVault(vault);

/** Starts replacing the open vault's custody key with its recovery key. */
export function RecoverVault() {
  const navigate = useNavigate();
  const { vault } = useVault();
  const { addError } = useErrors();
  const submission = useVaultSubmit(addError);
  const back = () => navigate('/keys');

  return (
    <VaultPage
      title={<Trans>Recover This Vault</Trans>}
      onBack={back}
      // It stays open while it's submitted, so that an error isn't lost.
      isPossible={submission.pending || (vault !== null && canStart(vault))}
    >
      {vault?.setup && (
        <RecoveryForm
          setup={vault.setup}
          submission={submission}
          onBack={back}
        />
      )}
    </VaultPage>
  );
}

function RecoveryForm({
  setup,
  submission: { pending, submit },
  onBack,
}: {
  setup: VaultSetup;
  submission: VaultSubmission;
  onBack: () => void;
}) {
  const navigate = useNavigate();
  const { refreshVault } = useVault();
  const { addError } = useErrors();
  const { attach, pending: attaching } = useAttachVaultKey();
  const offers = useOpenVaultOffers();
  const { recovery } = setup;

  const [useCopy, setUseCopy] = useState(recovery.can_sign);
  const [words, setWords] = useState<string[]>(() =>
    Array.from({ length: countMissingKeys(recovery) }, () => ''),
  );
  const [custody, setCustody] = useState(NEW_CUSTODY_KEY);

  const isComplete = useCopy || words.every(isPossibleKey);
  const recovery_keys = useCopy ? null : words.map(cleanKey);

  const request = (params: VaultPaymentParams): StartVaultRecovery => ({
    recovery_keys,
    custody_keys: custody.keys,
    custody_threshold: custody.threshold,
    ...params,
  });

  const payment = useVaultPayment({
    canVaultPay: false,
    key: isComplete ? JSON.stringify([recovery_keys, custody]) : null,
    request: (params) => commands.startVaultRecovery(request(params)),
  });
  const wait = formatWait(setup.recovery_wait);
  const isCustodyKey = payment.cost.errorKind === 'vault_custody_key';

  const isStillTakeable =
    offers !== null && (offers.takeable.length > 0 || offers.stuck.length > 0);

  const start = () =>
    submit(async () => {
      const { confirmed } = payment;
      if (!confirmed) return;
      await commands.startVaultRecovery(
        request({ ...confirmed, auto_submit: true }),
      );
      navigate('/wallet');
      void refreshVault();
    });

  const useAsCustodyKey = async () => {
    try {
      // Only one of them may be the custody key, and adding the others does no harm.
      for (const key of words.map(cleanKey)) await attach(key);
      navigate('/wallet');
    } catch (error) {
      addError(toCustomError(error));
    }
  };

  return (
    <>
      <Panel title={<Trans>What Happens</Trans>}>
        <ol className='space-y-2 text-sm'>
          <Step number={1}>
            <Trans>Sage makes a new custody key.</Trans>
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
        {setup.custody.can_sign && (
          <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
            <Trans>
              Sage has this vault&apos;s custody key, so you don&apos;t need to
              recover. Changing the keys is faster and has no wait.
            </Trans>
          </p>
        )}
        {isStillTakeable && (
          <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
            <Trans>
              Coins are set aside for some of this vault&apos;s offers. Somebody
              can still take those offers during the recovery and after it,
              until you cancel them.
            </Trans>
          </p>
        )}
        {offers?.hasUnknown && (
          <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
            {offersEnabled ? (
              <Trans>
                Coins are set aside for offers that this wallet doesn&apos;t
                have. Somebody may still be able to take those offers, until you
                take the coins back on the Offers page.
              </Trans>
            ) : (
              <Trans>
                Coins are set aside for offers that this wallet doesn&apos;t
                have. Somebody may still be able to take those offers during and
                after the recovery.
              </Trans>
            )}{' '}
            {offersEnabled && !setup.custody.can_sign && (
              <Trans>That has to wait until the recovery is finished.</Trans>
            )}
          </p>
        )}
      </Panel>
      <Panel title={<Trans>Recovery Key</Trans>}>
        {recovery.can_sign && (
          <div
            role='radiogroup'
            aria-label={t`Recovery Key`}
            className='space-y-2'
          >
            <Choice
              icon={LifeBuoy}
              isSelected={useCopy}
              title={<Trans>Use the Copy in Sage</Trans>}
              description={<Trans>Matches this vault</Trans>}
              onSelect={() => setUseCopy(true)}
            />
            <Choice
              icon={PenLine}
              isSelected={!useCopy}
              title={<Trans>Enter the 24 Words</Trans>}
              description={<Trans>From your backup</Trans>}
              onSelect={() => setUseCopy(false)}
            />
          </div>
        )}
        {!useCopy && <RecoveryWordsFields words={words} onChange={setWords} />}
      </Panel>
      {isCustodyKey ? (
        <Alert>
          <Info className='h-4 w-4' />
          <AlertTitle>
            <Trans>That&apos;s your custody key</Trans>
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
              onClick={useAsCustodyKey}
            >
              <Trans>Use It in Sage</Trans>
            </LoadingButton>
          </AlertDescription>
        </Alert>
      ) : (
        <>
          <Disclosure label={<Trans>Advanced</Trans>}>
            <CustodyKeysField
              value={custody}
              onChange={setCustody}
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
              <Trans>Start Recovery</Trans>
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
      className={`flex w-full items-center gap-3 rounded-lg border p-3 text-left text-sm transition-colors focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring ${isSelected ? 'border-primary' : 'hover:border-foreground/60'}`}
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
