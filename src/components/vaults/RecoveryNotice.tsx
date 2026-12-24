import { commands, VaultInfo, VaultRecoveryInfo } from '@/bindings';
import { DetailLine, Disclosure, Panel } from '@/components/PageLayout';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { useVault } from '@/contexts/VaultContext';
import { useErrors } from '@/hooks/useErrors';
import { useNowSeconds } from '@/hooks/useNowSeconds';
import { toCustomError } from '@/lib/errors';
import { formatTimestamp } from '@/lib/utils';
import { describeKeys, shortKey, timeLeft } from '@/lib/vaults';
import { Trans } from '@lingui/react/macro';
import { Check, Clock, ShieldAlert, TriangleAlert } from 'lucide-react';
import { ReactNode, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { AddVaultKeyDialog } from './AddVaultKeyDialog';
import { CancelButton } from './OperationNotice';
import {
  FinishRecoveryDialog,
  FinishWarning,
  StopRecoveryDialog,
} from './RecoveryDialogs';

interface RecoveryNoticeProps {
  vault: VaultInfo;
  recovery: VaultRecoveryInfo;
}

/** How the running recovery is going, and what can be done about it. */
export function RecoveryNotice(props: RecoveryNoticeProps) {
  return props.recovery.is_expected ? (
    <ExpectedRecovery {...props} />
  ) : (
    <UnexpectedRecovery {...props} />
  );
}

/** How long is left until the recovery can be finished, or `null` if it's over or unknown. */
function useTimeLeft({ finishes_at, is_wait_over }: VaultRecoveryInfo) {
  const now = useNowSeconds();
  return finishes_at === null || is_wait_over
    ? null
    : timeLeft(finishes_at, now);
}

function UnexpectedRecovery({ recovery }: RecoveryNoticeProps) {
  const navigate = useNavigate();
  const { refreshVault } = useVault();
  const { addError } = useErrors();
  const [isAdding, setIsAdding] = useState(false);
  const left = useTimeLeft(recovery);

  const acknowledge = () => {
    commands
      .acknowledgeVaultRecovery({})
      .then(refreshVault)
      .catch((error) => addError(toCustomError(error)));
  };

  return (
    <Alert variant='destructive'>
      <ShieldAlert className='h-4 w-4' />
      <AlertTitle>
        <Trans>Someone started recovering this vault</Trans>
      </AlertTitle>
      <AlertDescription>
        <p>
          <Trans>It wasn&apos;t started in this copy of Sage.</Trans>{' '}
          {recovery.is_wait_over ? (
            <Trans>
              The wait is over, so new keys can take over the vault and
              everything in it at any moment.
            </Trans>
          ) : left ? (
            <Trans>
              If you don&apos;t stop it within <b>{left}</b>, new keys take over
              the vault and everything in it.
            </Trans>
          ) : (
            <Trans>
              If you don&apos;t stop it in time, new keys take over the vault
              and everything in it.
            </Trans>
          )}
        </p>
        {!recovery.can_stop && (
          <p className='mt-2'>
            <Trans>
              Only the everyday key can stop it, and Sage doesn&apos;t have
              that. If you do, add it now.
            </Trans>
          </p>
        )}
        <div className='mt-3 flex flex-col gap-2 sm:flex-row'>
          {recovery.can_stop ? (
            <Button
              variant='destructive'
              className='h-auto min-h-11 whitespace-normal sm:min-h-9'
              onClick={() => navigate('/keys/replace-recovery')}
            >
              <Trans>Stop and Replace Recovery Key</Trans>
            </Button>
          ) : (
            <Button
              variant='destructive'
              className='h-11 sm:h-9'
              onClick={() => setIsAdding(true)}
            >
              <Trans>Add Everyday Key</Trans>
            </Button>
          )}
          <Button
            variant='outline'
            className='h-auto min-h-11 whitespace-normal bg-background sm:min-h-9'
            onClick={acknowledge}
          >
            <Trans>I Started It on Another Device</Trans>
          </Button>
        </div>
        {isAdding && <AddVaultKeyDialog onClose={() => setIsAdding(false)} />}
      </AlertDescription>
    </Alert>
  );
}

function ExpectedRecovery({ vault, recovery }: RecoveryNoticeProps) {
  const navigate = useNavigate();
  const [dialog, setDialog] = useState<
    'add' | 'stop' | 'finish' | 'later' | null
  >(null);
  const now = useNowSeconds();
  const left = useTimeLeft(recovery);
  const { finish, can_stop, is_sealed, started_at, finishes_at, target } =
    recovery;

  const isReady = recovery.is_wait_over === true;
  const isAutomatic =
    vault.operation?.kind === 'finish_recovery' &&
    vault.operation.state === 'waiting';
  const canFinish =
    finish === 'available' ||
    finish === 'shared_control' ||
    finish === 'recover_again';
  const progress =
    started_at !== null && finishes_at !== null && finishes_at > started_at
      ? Math.min(
          1,
          Math.max(0, (now - started_at) / (finishes_at - started_at)),
        )
      : null;
  const finishTime =
    finishes_at && formatTimestamp(finishes_at, 'medium', 'short');

  let text: ReactNode;
  if (finish === 'stop_instead' || finish === 'unknown') {
    text = null;
  } else if (isReady) {
    text = (
      <Trans>
        Until it&apos;s finished, the old everyday key can still stop the
        recovery, and nothing can be sent.
      </Trans>
    );
  } else if (left) {
    text = (
      <Trans>
        Ready to finish in {left}, at about {finishTime}. You can receive, but
        not send, until it&apos;s done.
      </Trans>
    );
  } else if (finishes_at === null) {
    text = (
      <Trans>
        Sage is still finding out when it started. You can receive, but not
        send, until it&apos;s done.
      </Trans>
    );
  } else {
    text = (
      <Trans>
        Almost ready to finish. Sage goes by the time in the newest block, which
        can be a little behind.
      </Trans>
    );
  }

  return (
    <Panel
      title={
        <span className='flex items-center gap-2'>
          {isReady ? (
            <Check className='h-4 w-4 text-emerald-600' aria-hidden='true' />
          ) : (
            <Clock className='h-4 w-4' aria-hidden='true' />
          )}
          {isReady && canFinish ? (
            <Trans>Your recovery is ready to finish</Trans>
          ) : (
            <Trans>Recovery in Progress</Trans>
          )}
        </span>
      }
    >
      {!isReady && progress !== null && (
        <div
          className='h-2 overflow-hidden rounded-full bg-muted'
          aria-hidden='true'
        >
          <div
            className='h-full bg-primary'
            style={{ width: `${progress * 100}%` }}
          />
        </div>
      )}
      <StopReason recovery={recovery} />
      {text && <p className='text-sm text-muted-foreground'>{text}</p>}
      {(finish === 'recover_again' || finish === 'shared_control') && (
        <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
          <FinishWarning finish={finish} />
        </p>
      )}
      {isAutomatic && !isReady && (
        <p className='text-sm'>
          <Trans>
            Sage finishes it as soon as the wait is over, while this vault is
            open.
          </Trans>
        </p>
      )}
      <div className='flex flex-col gap-2 [&>button]:min-h-11 sm:flex-row sm:[&>button]:min-h-9'>
        {canFinish && !isAutomatic && isReady && (
          <Button onClick={() => setDialog('finish')}>
            <Trans>Finish Recovery</Trans>
          </Button>
        )}
        {canFinish && !isAutomatic && !isReady && (
          <Button variant='outline' onClick={() => setDialog('later')}>
            <Trans>Finish It for Me</Trans>
          </Button>
        )}
        {isAutomatic && (
          <CancelButton
            label={<Trans>Don&apos;t Finish It Automatically</Trans>}
          />
        )}
        {!is_sealed && !can_stop && (
          <Button onClick={() => setDialog('add')}>
            <Trans>Add Everyday Key</Trans>
          </Button>
        )}
        {can_stop && vault.setup && (
          <Button variant='outline' onClick={() => setDialog('stop')}>
            <Trans>Stop Recovery</Trans>
          </Button>
        )}
        {can_stop && (!vault.setup || finish === 'stop_instead') && (
          <Button
            variant='outline'
            className='h-auto whitespace-normal'
            onClick={() => navigate('/keys/replace-recovery')}
          >
            <Trans>Stop and Replace Recovery Key</Trans>
          </Button>
        )}
      </div>
      <Disclosure label={<Trans>Technical Details</Trans>}>
        <div className='space-y-2'>
          <DetailLine label={<Trans>New Everyday Key</Trans>}>
            {target ? (
              <>
                {describeKeys(target.everyday)}
                {target.everyday.keys.map(({ key }) => (
                  <div key={key} className='font-mono text-xs'>
                    {shortKey(key)}
                  </div>
                ))}
              </>
            ) : (
              <Trans>Unknown</Trans>
            )}
          </DetailLine>
          <DetailLine label={<Trans>Can Only Do What Was Decided</Trans>}>
            {is_sealed ? <Trans>Yes</Trans> : <Trans>No</Trans>}
          </DetailLine>
        </div>
        {finish === 'unknown_keys' && (
          <>
            <p className='tone-warning rounded-md border px-3 py-2 text-sm'>
              <FinishWarning finish={finish} />
            </p>
            {isReady && (
              <Button variant='outline' onClick={() => setDialog('finish')}>
                <Trans>Finish It Anyway</Trans>
              </Button>
            )}
          </>
        )}
      </Disclosure>
      {dialog === 'add' && (
        <AddVaultKeyDialog onClose={() => setDialog(null)} />
      )}
      {dialog === 'stop' && (
        <StopRecoveryDialog onClose={() => setDialog(null)} />
      )}
      {(dialog === 'finish' || dialog === 'later') && (
        <FinishRecoveryDialog
          recovery={recovery}
          whenReady={dialog === 'later'}
          onClose={() => setDialog(null)}
        />
      )}
    </Panel>
  );
}

/** Why the recovery should be stopped rather than finished, if that's the case. */
function StopReason({ recovery }: { recovery: VaultRecoveryInfo }) {
  const { finish, is_sealed, target, can_stop } = recovery;
  let reason: ReactNode;

  if (finish === 'unknown') {
    reason = (
      <Trans>
        Sage can&apos;t tell which keys this recovery leads to, so it won&apos;t
        finish it.
      </Trans>
    );
  } else if (!is_sealed && !can_stop) {
    reason = (
      <>
        <Trans>
          The app that started this recovery left it open, so whoever finishes
          it first can take what&apos;s in the vault. If you have the everyday
          key, add it now and stop the recovery.
        </Trans>{' '}
        {finish !== 'unknown_keys' && (
          <Trans>Otherwise, finish it as soon as the wait is over.</Trans>
        )}
      </>
    );
  } else if (finish !== 'stop_instead') {
    return null;
  } else if (!is_sealed) {
    reason = (
      <Trans>
        Stop this recovery now. The app that started it left it open, so whoever
        finishes it can take what&apos;s in the vault.
      </Trans>
    );
  } else if (target?.everyday.can_sign) {
    reason = (
      <Trans>
        This recovery would also let somebody else&apos;s key into the vault, or
        change the recovery key or wait. Stop it, since you still can.
      </Trans>
    );
  } else {
    reason = (
      <Trans>
        Sage doesn&apos;t have the new everyday key, so finishing this would
        lock you out here. Stop it, or add that key first.
      </Trans>
    );
  }

  return (
    <p
      role='alert'
      className='tone-danger flex gap-2 rounded-md border px-3 py-2 text-sm'
    >
      <TriangleAlert className='mt-0.5 h-4 w-4 shrink-0' aria-hidden='true' />
      <span>{reason}</span>
    </p>
  );
}
