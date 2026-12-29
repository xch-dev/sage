import React, { useEffect, useMemo, useState } from 'react';
import { AppIcon, appIconFromCommonView, AppModalShell } from 'sage-app-ui';
import {
  useSageSystemClient,
  type PendingBridgeApprovalView,
  type SageAppRuntimeRecordView,
} from 'sage-system-app-sdk';
import { Clock } from 'lucide-react';
import { AppApprovalBody } from './approval/AppApprovalBody';
import { parseXchFee } from './approval/fee';
import { sendXchHandleState } from './approval/handle';

function appNameFromRuntime(
  runtime: SageAppRuntimeRecordView | null,
): string | null {
  return runtime?.app.common.activeSnapshot.manifest.name ?? null;
}

function appIconFromRuntime(
  runtime: SageAppRuntimeRecordView | null,
): AppIcon | null {
  if (!runtime) return null;
  return appIconFromCommonView(runtime.app.common);
}

function appIdFromRuntime(
  runtime: SageAppRuntimeRecordView | null,
): string | null {
  return runtime?.app.common.identity.id ?? null;
}

function titleForApproval(approval: PendingBridgeApprovalView) {
  switch (approval.approval.kind) {
    case 'sendXch':
      return 'Approve XCH transaction';
    case 'getSecretKey':
      return 'Approve secret key access';
    case 'signCoinSpends':
      return 'Approve coin-spend signatures';
    case 'createOffer':
      return 'Approve offer';
    case 'createPartialOffer':
      return 'Approve partial offer';
    case 'signMessage':
      return 'Approve message signature';
    case 'openExternalUrl':
      return 'Approve external link';
    case 'capabilityGrant':
      return 'Approve permission grant';
    case 'networkWhitelistGrant':
      return 'Approve network access';
    case 'permissionGrants':
      return 'Approve permissions';
  }
}

function formatCountdown(expiresAt: number, now: number) {
  const seconds = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  return seconds <= 0 ? 'Expires now' : `Expires in ${seconds}s`;
}

function queueText(count: number) {
  if (count <= 0) return null;
  return `+${count} pending`;
}

function MetaPill({ children }: { children: React.ReactNode }) {
  return (
    <span className='inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] uppercase tracking-wide text-muted-foreground'>
      {children}
    </span>
  );
}

export function App() {
  const sage = useSageSystemClient();

  const [approvals, setApprovals] = useState<PendingBridgeApprovalView[]>([]);
  const [activeAppId, setActiveAppId] = useState<string | null>(null);
  const [activeAppName, setActiveAppName] = useState<string | null>(null);
  const [activeAppIcon, setActiveAppIcon] = useState<AppIcon | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [working, setWorking] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const [error, setError] = useState<string | null>(null);
  const [feeDraft, setFeeDraft] = useState<{
    approvalId: string | null;
    value: string;
  }>({ approvalId: null, value: '0' });
  // The approval whose changed handle the user acknowledged, if any.
  const [handleAck, setHandleAck] = useState<string | null>(null);

  async function refreshActiveRuntime() {
    const active = await sage.runtimeManager.getActiveTaskbarRuntime();

    setActiveAppId(appIdFromRuntime(active));
    setActiveAppName(appNameFromRuntime(active));
    setActiveAppIcon(appIconFromRuntime(active));

    return active;
  }

  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    async function refreshInitialState() {
      try {
        const [pending, active] = await Promise.all([
          sage.bridgeApprovals.listPending(),
          sage.runtimeManager.getActiveTaskbarRuntime(),
        ]);

        setApprovals(pending);
        setActiveAppId(appIdFromRuntime(active));
        setActiveAppName(appNameFromRuntime(active));
        setActiveAppIcon(appIconFromRuntime(active));
      } catch (err) {
        console.error('[approval] refreshInitialState failed', err);
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setLoaded(true);
      }
    }

    void refreshInitialState();
  }, [sage]);

  useEffect(() => {
    const offApprovals = sage.bridgeApprovals.onChanged((event) => {
      setApprovals(event.approvals);
    });

    const offActiveRuntime = sage.runtimeManager.onActiveTaskbarRuntimeChanged(
      () => {
        void refreshActiveRuntime().catch((err) => {
          console.error('[approval] failed to refresh active runtime', err);
        });
      },
    );

    return () => {
      offApprovals();
      offActiveRuntime();
    };
  }, [sage]);

  const activeApprovals = useMemo(() => {
    if (!activeAppId) return [];

    return approvals
      .filter((item) => item.appId === activeAppId)
      .sort((a, b) => a.expiresAtMs - b.expiresAtMs);
  }, [approvals, activeAppId]);

  const activeApproval = activeApprovals[0] ?? null;
  const feeInput =
    activeApproval && feeDraft.approvalId === activeApproval.approvalId
      ? feeDraft.value
      : '0';
  const selectedFee =
    activeApproval?.approval.kind === 'sendXch' ? parseXchFee(feeInput) : null;
  const handle =
    activeApproval?.approval.kind === 'sendXch'
      ? sendXchHandleState(activeApproval.approval)
      : null;
  const handleChangeAcknowledged =
    !!activeApproval && handleAck === activeApproval.approvalId;
  const partialOfferBlocked =
    activeApproval?.approval.kind === 'createPartialOffer' &&
    activeApproval.approval.summary.requestedRevocationAddress !== null;
  const handleBlocked =
    !!handle &&
    (!!handle.error || (!!handle.previousAddress && !handleChangeAcknowledged));
  const pendingForActiveAppCount = activeApprovals.length;
  const queuedApprovalCount = Math.max(0, pendingForActiveAppCount - 1);

  const countdownText = activeApproval
    ? formatCountdown(activeApproval.expiresAtMs, now)
    : null;

  useEffect(() => {
    setExpanded(false);
    setError(null);
  }, [activeApproval?.approvalId]);

  async function resolve(approved: boolean) {
    if (!activeApproval || working) return;

    const selectedFeeMojos =
      approved && activeApproval.approval.kind === 'sendXch'
        ? selectedFee?.mojos
        : undefined;
    if (
      approved &&
      activeApproval.approval.kind === 'sendXch' &&
      !selectedFeeMojos
    ) {
      setError('Enter a valid network fee before approving.');
      return;
    }

    if (approved && partialOfferBlocked) return;

    if (approved && handleBlocked) {
      setError(
        handle?.error
          ? 'The handle could not be verified.'
          : 'Confirm the new address before approving.',
      );
      return;
    }

    setWorking(true);
    setError(null);

    try {
      await sage.bridgeApprovals.resolve({
        approvalId: activeApproval.approvalId,
        approved,
        reason: approved ? null : 'User denied the request',
        approvalResponse: selectedFeeMojos
          ? {
              kind: 'sendXch',
              response: {
                selectedFee: selectedFeeMojos,
                // Sage rejects the send if the handle resolves anywhere else
                // by the time it's submitted.
                confirmedAddress: handle?.address ?? null,
              },
            }
          : undefined,
      });

      setApprovals(await sage.bridgeApprovals.listPending());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorking(false);
    }
  }

  if (!loaded) {
    return null;
  }

  if (!activeApproval) {
    return (
      <AppModalShell
        title='No approval pending'
        appName='Bridge Approval'
        appIcon={null}
        footer={
          <div className='flex justify-end'>
            <button
              type='button'
              onClick={() => {
                void sage.runtimeManager.closeSelf();
              }}
              className='rounded-md border border-border px-3 py-2 text-sm hover:bg-muted'
            >
              Close
            </button>
          </div>
        }
      >
        <div className='text-sm text-muted-foreground'>
          There are no approval requests to review.
        </div>
      </AppModalShell>
    );
  }

  if (!activeAppId || !activeAppName) {
    return (
      <AppModalShell
        title='Approval state issue'
        appName='Bridge Approval'
        appIcon={null}
      >
        <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-sm text-destructive'>
          Approval exists, but no active taskbar app was resolved.
        </div>
      </AppModalShell>
    );
  }

  const moreText = queueText(queuedApprovalCount);

  return (
    <AppModalShell
      title={titleForApproval(activeApproval)}
      appName={activeAppName}
      appIcon={activeAppIcon}
      footer={
        <div className='flex items-center justify-end gap-3'>
          <div className='flex items-center gap-2'>
            <button
              type='button'
              disabled={working}
              onClick={() => void resolve(false)}
              className='rounded-md border border-border px-3 py-1.5 text-sm hover:bg-muted disabled:opacity-50'
            >
              Reject
            </button>

            <button
              type='button'
              disabled={
                working ||
                handleBlocked ||
                partialOfferBlocked ||
                (activeApproval.approval.kind === 'sendXch' &&
                  selectedFee === null)
              }
              onClick={() => void resolve(true)}
              className='rounded-md bg-primary px-3 py-1.5 text-sm font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50'
            >
              Approve
            </button>
          </div>
        </div>
      }
    >
      <div className='space-y-4'>
        <div className='flex flex-wrap items-center gap-2'>
          <div className='text-sm font-semibold'>Approval required</div>

          {countdownText ? (
            <MetaPill>
              <Clock className='h-3 w-3' />
              {countdownText}
            </MetaPill>
          ) : null}

          {moreText ? <MetaPill>{moreText}</MetaPill> : null}
        </div>

        <AppApprovalBody
          approval={activeApproval.approval}
          appName={activeAppName}
          expanded={expanded}
          working={working}
          feeInput={feeInput}
          onFeeInputChange={(value) =>
            setFeeDraft({
              approvalId: activeApproval.approvalId,
              value,
            })
          }
          handleChangeAcknowledged={handleChangeAcknowledged}
          onHandleChangeAcknowledgedChange={(value) =>
            setHandleAck(value ? activeApproval.approvalId : null)
          }
        />

        {error ? (
          <div className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive'>
            {error}
          </div>
        ) : null}
      </div>
    </AppModalShell>
  );
}
