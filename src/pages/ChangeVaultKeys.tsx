import { offersEnabled } from '@/lib/features';
import {
  ChangeVaultKeys as ChangeVaultKeysRequest,
  commands,
  VaultInfo,
  VaultKeyGroup,
  VaultSetup,
} from '@/bindings';
import {
  ActionBar,
  DetailLine,
  Panel,
  Steps,
  SwitchRow,
} from '@/components/PageLayout';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { LoadingButton } from '@/components/ui/loading-button';
import {
  CustodyKeys,
  CustodyKeysField,
  NEW_CUSTODY_KEY,
} from '@/components/vaults/CustodyKeysField';
import { RecoveryWaitField } from '@/components/vaults/RecoveryWaitField';
import { RecoveryWordsSteps } from '@/components/vaults/RecoveryWordsPanel';
import { UnitAmount } from '@/components/vaults/VaultCostPanel';
import { VaultPage } from '@/components/vaults/VaultPage';
import { VaultPaymentPanel } from '@/components/vaults/VaultPaymentPanel';
import { useVault } from '@/contexts/VaultContext';
import { useErrors } from '@/hooks/useErrors';
import { useRecoveryWords } from '@/hooks/useNewWords';
import { useOpenVaultOffers } from '@/hooks/useOpenVaultOffers';
import { useStepFocus } from '@/hooks/useStepFocus';
import { useVaultCost } from '@/hooks/useVaultCost';
import { useVaultPayment, VaultPaymentParams } from '@/hooks/useVaultPayment';
import { useVaultSubmit, VaultSubmission } from '@/hooks/useVaultSubmit';
import {
  canUseVault,
  describeKeys,
  formatWait,
  HOUR,
  parseWait,
  shortKey,
} from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Plural, Trans } from '@lingui/react/macro';
import { Info, TriangleAlert } from 'lucide-react';
import { ReactNode, useState } from 'react';
import { useNavigate } from 'react-router-dom';

const CHOOSE_STEP = 0;
const WORDS_STEP = 1;
const CHECK_STEP = 2;
const REVIEW_STEP = 3;

/** Changes who controls the open vault, which its custody key approves without any wait. */
export function ChangeVaultKeys() {
  const navigate = useNavigate();
  const { vault } = useVault();
  const { addError } = useErrors();
  const [step, setStep] = useState(CHOOSE_STEP);
  const submission = useVaultSubmit(addError);

  return (
    <VaultPage
      title={<Trans>Change Keys</Trans>}
      onBack={() =>
        step === CHOOSE_STEP ? navigate('/keys') : setStep(CHOOSE_STEP)
      }
      // It stays open while it's submitted, so that an error isn't lost.
      isPossible={submission.pending || (vault !== null && canChange(vault))}
    >
      {vault?.setup && (
        <ChangeForm
          setup={vault.setup}
          step={step}
          setStep={setStep}
          submission={submission}
        />
      )}
    </VaultPage>
  );
}

const canChange = (vault: VaultInfo) =>
  canUseVault(vault) && vault.setup !== null;

interface ChangeFormProps {
  setup: VaultSetup;
  step: number;
  setStep: (step: number) => void;
  submission: VaultSubmission;
}

function ChangeForm({
  setup,
  step,
  setStep,
  submission: { pending, submit },
}: ChangeFormProps) {
  const navigate = useNavigate();
  const { refreshVault } = useVault();
  const headingRef = useStepFocus(step);
  const { mnemonic, regenerate, verifiedWords, confirmWords } =
    useRecoveryWords();
  const offers = useOpenVaultOffers();

  const [changesCustody, setChangesCustody] = useState(true);
  const [changesRecovery, setChangesRecovery] = useState(false);
  const [changesWait, setChangesWait] = useState(false);
  const [custody, setCustody] = useState(NEW_CUSTODY_KEY);
  const [waitHours, setWaitHours] = useState(
    (setup.recovery_wait / HOUR).toString(),
  );
  const [saveWords, setSaveWords] = useState(true);
  const [cancelsOffers, setCancelsOffers] = useState(true);
  // Once they're being cancelled, it must not be done again if the change itself didn't work.
  const [isCancelling, setIsCancelling] = useState(false);
  const [cancelAttempt, setCancelAttempt] = useState(0);

  const newWait = changesWait ? parseWait(waitHours) : setup.recovery_wait;
  const currentWait = formatWait(setup.recovery_wait);
  const isNewWait = newWait !== setup.recovery_wait;
  const isChanged = changesCustody || changesRecovery || isNewWait;
  const isReview = step === REVIEW_STEP;

  const request = (params: VaultPaymentParams): ChangeVaultKeysRequest => ({
    custody_keys: changesCustody ? custody.keys : null,
    custody_threshold: changesCustody ? custody.threshold : null,
    recovery_keys: changesRecovery ? [verifiedWords] : null,
    recovery_threshold: changesRecovery ? 1 : null,
    save_recovery_keys: changesRecovery && saveWords,
    recovery_wait: isNewWait ? newWait : null,
    ...params,
  });

  const payment = useVaultPayment({
    canVaultPay: true,
    key: isReview && (!changesRecovery || verifiedWords) ? 'review' : null,
    request: (params) => commands.changeVaultKeys(request(params)),
  });

  const takeable = offers?.takeable ?? [];
  const toCancel =
    offersEnabled && cancelsOffers && !isCancelling ? takeable : [];
  const offer_ids = toCancel.map((offer) => offer.offer_id);
  const cancelCost = useVaultCost(
    payment.fee,
    isReview && offer_ids.length > 0
      ? JSON.stringify([cancelAttempt, offer_ids])
      : null,
    async (fee) => {
      const { summary, coin_spends } = await commands.cancelOffers({
        offer_ids,
        ...fee,
        auto_submit: false,
      });
      return { fee: summary.fee, payer: null, coin_spends };
    },
  );
  const isReady =
    payment.confirmed !== null &&
    offers !== null &&
    (offer_ids.length === 0 || cancelCost.cost !== null);

  const change = () =>
    submit(async () => {
      const { confirmed } = payment;
      if (!isReady || !confirmed) return;

      if (offer_ids.length > 0 && cancelCost.cost) {
        // The preview shows the batch total. Reusing it as a per-offer fee would multiply it.
        try {
          await commands.signCoinSpends({
            coin_spends: cancelCost.cost.coin_spends,
            auto_submit: true,
          });
        } catch (error) {
          // The coins may have changed. Require a fresh preview before retrying.
          setCancelAttempt((attempt) => attempt + 1);
          throw error;
        }
        setIsCancelling(true);
      }

      await commands.changeVaultKeys(
        request({ ...confirmed, auto_submit: true }),
      );
      navigate('/keys');
      void refreshVault();
    });

  const names = changesRecovery
    ? [t`Choose`, t`New Recovery Key`, t`Verify`, t`Review`]
    : [t`Choose`, t`Review`];

  return (
    <>
      <Steps current={isReview ? names.length - 1 : step} names={names} />
      {step === CHOOSE_STEP && (
        <>
          <Panel
            ref={headingRef}
            title={<Trans>What do you want to change?</Trans>}
          >
            <SwitchRow
              label={<Trans>Custody Key</Trans>}
              description={
                <Trans>
                  If you replace a device, or somebody else may have the key
                </Trans>
              }
              checked={changesCustody}
              onChange={setChangesCustody}
            />
            <SwitchRow
              label={<Trans>Recovery Key</Trans>}
              description={
                <Trans>
                  If you lost your backup, or somebody may have seen it
                </Trans>
              }
              checked={changesRecovery}
              onChange={setChangesRecovery}
            />
            <SwitchRow
              label={<Trans>Recovery Wait</Trans>}
              description={currentWait}
              checked={changesWait}
              onChange={setChangesWait}
            />
          </Panel>
          {changesCustody && (
            <Panel title={<Trans>New Custody Key</Trans>}>
              <CustodyKeysField
                value={custody}
                onChange={setCustody}
                wallets={payment.wallets}
              />
            </Panel>
          )}
          {changesWait && (
            <Panel title={<Trans>New Recovery Wait</Trans>}>
              <RecoveryWaitField value={waitHours} onChange={setWaitHours} />
            </Panel>
          )}
          <ActionBar>
            <Button variant='outline' onClick={() => navigate('/keys')}>
              <Trans>Cancel</Trans>
            </Button>
            <Button
              disabled={!isChanged || newWait === null}
              onClick={() =>
                setStep(changesRecovery ? WORDS_STEP : REVIEW_STEP)
              }
            >
              <Trans>Continue</Trans>
            </Button>
          </ActionBar>
        </>
      )}
      {(step === WORDS_STEP || step === CHECK_STEP) && (
        <RecoveryWordsSteps
          ref={headingRef}
          isChecking={step === CHECK_STEP}
          onCheckingChange={(isChecking) =>
            setStep(isChecking ? CHECK_STEP : WORDS_STEP)
          }
          mnemonic={mnemonic}
          onRegenerate={regenerate}
          isSaved={saveWords}
          onSavedChange={setSaveWords}
          onBack={() => setStep(CHOOSE_STEP)}
          onDone={() => {
            confirmWords();
            setStep(REVIEW_STEP);
          }}
        />
      )}
      {isReview && (
        <>
          <Panel
            ref={headingRef}
            title={<Trans>Change who controls this vault?</Trans>}
          >
            <DetailLine label={<Trans>Custody Key</Trans>}>
              {changesCustody ? (
                <Replaced group={setup.custody}>
                  <NewCustodyKeys custody={custody} />
                </Replaced>
              ) : payment.cost.cost?.replaces_custody_key ? (
                <Replaced group={setup.custody}>
                  <NewCustodyKeys custody={NEW_CUSTODY_KEY} />
                </Replaced>
              ) : (
                <Trans>No Change</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Recovery Key</Trans>}>
              {changesRecovery ? (
                <Replaced group={setup.recovery}>
                  {saveWords ? (
                    <Trans>24 new words, backed up and in Sage</Trans>
                  ) : (
                    <Trans>24 new words, backed up</Trans>
                  )}
                </Replaced>
              ) : (
                <Trans>No Change</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Recovery Wait</Trans>}>
              {isNewWait && newWait !== null ? (
                <>
                  <s className='font-normal text-muted-foreground'>
                    {currentWait}
                  </s>{' '}
                  → {formatWait(newWait)}
                </>
              ) : (
                <Trans>{currentWait}, no change</Trans>
              )}
            </DetailLine>
            <DetailLine label={<Trans>Funds Moved</Trans>}>
              <Trans>None</Trans>
            </DetailLine>
            <DetailLine label={<Trans>Takes Effect</Trans>}>
              <Trans>In about a minute, after any earlier transactions</Trans>
            </DetailLine>
            {payment.cost.cost?.replaces_custody_key && (
              <Note>
                <Trans>
                  This vault was already set up exactly like that before, so
                  Sage makes a new custody key too. Otherwise, what was signed
                  back then could be used again.
                </Trans>
              </Note>
            )}
            {changesCustody && (
              <Note>
                <Trans>
                  The old custody key can&apos;t send from the vault or stop a
                  recovery anymore.
                </Trans>
              </Note>
            )}
            {changesRecovery && (
              <Note>
                <Trans>
                  Once the change is confirmed, the old recovery words will no
                  longer work for this vault. Keep them if another wallet or
                  vault still needs them.
                </Trans>
              </Note>
            )}
          </Panel>
          {isCancelling ? (
            <Alert>
              <Info className='h-4 w-4' />
              <AlertTitle>
                <Trans>Your offers are being cancelled</Trans>
              </AlertTitle>
              <AlertDescription>
                <Trans>
                  The keys haven&apos;t changed yet. Try again in about a
                  minute.
                </Trans>
              </AlertDescription>
            </Alert>
          ) : (
            offers && (
              <OpenOffers
                ending={offers.ending.length}
                takeable={takeable.length}
                stuck={offers.stuck.length}
                hasUnknown={offers.hasUnknown}
                cancels={cancelsOffers}
                onCancelsChange={setCancelsOffers}
                cost={
                  cancelCost.cost ? (
                    <UnitAmount amount={cancelCost.cost.fee} />
                  ) : (
                    '…'
                  )
                }
                error={cancelCost.error}
              />
            )
          )}
          <VaultPaymentPanel payment={payment} />
          <ActionBar>
            <Button
              variant='outline'
              disabled={pending}
              onClick={() => setStep(CHOOSE_STEP)}
            >
              <Trans>Back</Trans>
            </Button>
            <LoadingButton
              loading={pending}
              loadingText={t`Submitting`}
              disabled={!isReady}
              onClick={change}
            >
              <Trans>Change Keys</Trans>
            </LoadingButton>
          </ActionBar>
        </>
      )}
    </>
  );
}

function Note({ children }: React.PropsWithChildren) {
  return <p className='text-sm text-muted-foreground'>{children}</p>;
}

/** The keys that are there now, and what replaces them. */
function Replaced({
  group,
  children,
}: React.PropsWithChildren<{ group: VaultKeyGroup }>) {
  return (
    <>
      <s className='font-normal text-muted-foreground'>
        {group.keys.length === 1
          ? shortKey(group.keys[0].key)
          : describeKeys(group)}
      </s>{' '}
      → {children}
    </>
  );
}

function NewCustodyKeys({ custody }: { custody: CustodyKeys }) {
  const { keys, threshold } = custody;
  const count = keys.length;

  if (count > 1) {
    return (
      <Trans>
        {threshold} of {count} keys, saved in Sage
      </Trans>
    );
  }

  return keys[0].kind === 'new' ? (
    <Trans>New key, saved in Sage</Trans>
  ) : (
    <Trans>Backed up by another wallet&apos;s seed phrase</Trans>
  );
}

/** What happens to the vault's offers, and whether to cancel those that would stay open. */
function OpenOffers({
  ending,
  takeable,
  stuck,
  hasUnknown,
  cancels,
  onCancelsChange,
  cost,
  error,
}: {
  ending: number;
  takeable: number;
  stuck: number;
  hasUnknown: boolean;
  cancels: boolean;
  onCancelsChange: (cancels: boolean) => void;
  cost: ReactNode;
  error: string | null;
}) {
  const count = ending + takeable + stuck;
  if (count === 0 && !hasUnknown) return null;

  return (
    <Alert>
      <TriangleAlert className='h-4 w-4' />
      <AlertTitle>
        {count > 0 ? (
          <Plural
            value={count}
            one='You have # open offer'
            other='You have # open offers'
          />
        ) : (
          <Trans>Coins are set aside for other offers</Trans>
        )}
      </AlertTitle>
      <AlertDescription className='space-y-2'>
        {ending > 0 && (
          <p>
            <Plural
              value={ending}
              one='# offer ends when the keys change.'
              other='# offers end when the keys change.'
            />
          </p>
        )}
        {takeable > 0 && (
          <>
            <p>
              <Plural
                value={takeable}
                one='# offer has coins set aside, so somebody could still take it afterwards.'
                other='# offers have coins set aside, so somebody could still take them afterwards.'
              />
            </p>
            {offersEnabled && (
              <div className='text-foreground'>
                <SwitchRow
                  label={
                    <Plural
                      value={takeable}
                      one='Cancel It First'
                      other='Cancel Them First'
                    />
                  }
                  description={
                    cancels && (
                      <Trans>
                        It takes a transaction of its own. Network fee: {cost}
                      </Trans>
                    )
                  }
                  checked={cancels}
                  onChange={onCancelsChange}
                />
              </div>
            )}
            {offersEnabled && cancels && error && (
              <p
                role='alert'
                className='tone-danger rounded-md border px-3 py-2'
              >
                {error}
              </p>
            )}
          </>
        )}
        {stuck > 0 && (
          <p>
            <Plural
              value={stuck}
              one="# offer can't be cancelled yet, so somebody could still take it afterwards."
              other="# offers can't be cancelled yet, so somebody could still take them afterwards."
            />
          </p>
        )}
        {hasUnknown && (
          <p>
            {offersEnabled ? (
              <Trans>
                The Offers page lists coins that are set aside for offers which
                this wallet doesn&apos;t have. Take them back there, or somebody
                may still be able to take those offers.
              </Trans>
            ) : (
              <Trans>
                Coins are set aside for offers that this wallet doesn&apos;t
                have. Somebody may still be able to take those offers after the
                keys change.
              </Trans>
            )}
          </p>
        )}
      </AlertDescription>
    </Alert>
  );
}
