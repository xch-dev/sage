import { VaultInfo, VaultKeyGroup } from '@/bindings';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { hasSameKeys } from '@/lib/vaults';
import { Trans } from '@lingui/react/macro';
import { TriangleAlert } from 'lucide-react';
import { useEffect } from 'react';
import { useLocalStorage } from 'usehooks-ts';

/** The everyday keys that the recovery of each vault leads to, by vault ID. */
type Targets = Partial<Record<string, VaultKeyGroup>>;

function withTarget(targets: Targets, id: string, target?: VaultKeyGroup) {
  const others = Object.entries(targets).filter(([key]) => key !== id);
  return Object.fromEntries(target ? [...others, [id, target]] : others);
}

/**
 * Says so if the user's recovery was stopped from somewhere else, which the everyday key can do at any
 * time. That could happen long after it started, or while Sage is closed, so what the recovery leads to
 * is remembered until it's over.
 */
export function StoppedRecoveryNotice({ vault }: { vault: VaultInfo }) {
  const [targets, setTargets] = useLocalStorage<Targets>(
    'vaultRecoveryTargets',
    {},
  );
  const { vault_id: id, state, setup, recovery, operation } = vault;
  const target = targets[id];

  const isStoppedHere = operation?.kind === 'stop_recovery';
  const isFinished =
    state === 'active' &&
    target !== undefined &&
    setup !== null &&
    hasSameKeys(setup.everyday, target);

  let next = target;
  if (isStoppedHere || isFinished) {
    next = undefined;
  } else if (recovery) {
    next = recovery.is_expected ? recovery.target?.everyday : undefined;
  }

  // The keys are compared, since every refresh has new objects.
  const isChanged =
    next === undefined || target === undefined
      ? next !== target
      : !hasSameKeys(next, target);

  useEffect(() => {
    if (!isChanged) return;
    setTargets((targets) => withTarget(targets, id, next));
  }, [id, isChanged, next, setTargets]);

  if (state !== 'active' || setup === null || next === undefined) return null;

  const dismiss = () => setTargets((targets) => withTarget(targets, id));

  return (
    <Alert role='status' variant='warning'>
      <TriangleAlert className='h-4 w-4' aria-hidden='true' />
      <AlertTitle>
        <Trans>Your recovery was stopped</Trans>
      </AlertTitle>
      <AlertDescription>
        <p>
          <Trans>
            Somebody stopped it with the vault&apos;s everyday key. If that
            wasn&apos;t you, they can also send from the vault.
          </Trans>
        </p>
        <Button className='mt-3' variant='outline' onClick={dismiss}>
          <Trans>Dismiss</Trans>
        </Button>
      </AlertDescription>
    </Alert>
  );
}
