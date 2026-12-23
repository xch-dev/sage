import { VaultInfo } from '@/bindings';
import { Banner } from '@/components/Banner';
import { useVault } from '@/contexts/VaultContext';
import {
  canAddEverydayKeys,
  hasEverydayKeys,
  isChangingVault,
  isEndingRecovery,
} from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Clock, Eye, LucideIcon, ShieldAlert } from 'lucide-react';
import { useLocation } from 'react-router-dom';

/** Says why the open vault can't send, on every page that doesn't explain it at the top anyway. */
export function VaultBanner() {
  const { vault } = useVault();
  const { pathname } = useLocation();

  if (!vault || pathname === '/wallet' || pathname.startsWith('/keys')) {
    return null;
  }

  const status = vaultStatus(vault);
  if (!status) return null;
  const { message, icon: Icon, isUrgent } = status;

  return (
    <Banner
      message={message}
      isUrgent={isUrgent}
      icon={<Icon className='h-3 w-3 shrink-0' aria-hidden='true' />}
    />
  );
}

function vaultStatus(
  vault: VaultInfo,
): { message: string; icon: LucideIcon; isUrgent?: boolean } | null {
  switch (vault.state) {
    case 'closed':
      return {
        message: t`This vault was closed. Don't send anything to it.`,
        icon: ShieldAlert,
        isUrgent: true,
      };
    case 'not_synced':
      return { message: t`Still looking for this vault`, icon: Clock };
    case 'recovering':
      if (isEndingRecovery(vault)) {
        return { message: endingMessage(vault), icon: Clock };
      }
      return vault.recovery?.is_expected
        ? {
            message: t`Recovery in progress. You can receive, but not send.`,
            icon: Clock,
          }
        : {
            message: t`Someone started recovering this vault. Open the wallet page to stop it.`,
            icon: ShieldAlert,
            isUrgent: true,
          };
    case 'active':
      if (isChangingVault(vault)) {
        return { message: changeMessage(vault), icon: Clock };
      }
      return hasEverydayKeys(vault)
        ? null
        : { message: viewOnlyMessage(vault), icon: Eye };
  }
}

function viewOnlyMessage(vault: VaultInfo): string {
  if (canAddEverydayKeys(vault)) {
    return t`View-only vault. Add its everyday key to send from here.`;
  }
  return vault.setup === null
    ? t`View-only vault. Sage doesn't know how it's set up.`
    : t`View-only vault. Sage can't use its kind of everyday key yet.`;
}

function endingMessage({ operation }: VaultInfo): string {
  return operation?.kind === 'stop_recovery'
    ? t`The recovery is being stopped. You can't send until then.`
    : t`The recovery is being finished. You can't send until then.`;
}

function changeMessage({ operation }: VaultInfo): string {
  if (operation?.state === 'needs_key') {
    return t`The recovery needs your recovery words again. Open the wallet page to enter them.`;
  }
  if (operation?.kind === 'start_recovery') {
    return t`The recovery is starting. You can receive, but not send.`;
  }
  return operation?.state === 'waiting'
    ? t`The keys change once everything that you sent before is done. You can't send until then.`
    : t`The keys are being changed. You can send again in a moment.`;
}
