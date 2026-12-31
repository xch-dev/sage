import type { AgentApprovalView } from '@/bindings';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { toApprovalRequest } from '@/lib/agentPermissions';
import type { ApprovalDecision } from 'sage-app-ui';
import { ApprovalBody, approvalTitle, useApprovalDecision } from 'sage-app-ui';
import { plural, t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { BotIcon } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';

/** The dialog can open under the user's pointer, so approving takes a moment. */
const APPROVE_DELAY_MS = 1000;

export type AgentDecision = Extract<ApprovalDecision, { error: null }>;

interface AgentApprovalDialogProps {
  approval: AgentApprovalView;
  /** How many of agents' requests wait after this one. */
  queued: number;
  approve: (decision: AgentDecision) => Promise<void>;
  reject: () => Promise<void>;
  /** Rejects everything this agent asks for, and stops it. */
  pause: () => Promise<void>;
}

function errorText(error: unknown): string {
  const reason = (error as { reason?: unknown } | null)?.reason;
  if (typeof reason === 'string') return reason;
  return error instanceof Error ? error.message : String(error);
}

/** An error shows below the request, which the user may have scrolled past. */
function bringIntoView(element: HTMLElement | null) {
  element?.scrollIntoView?.({ block: 'nearest' });
}

function minutesAgo(atMs: number, now: number): string {
  const minutes = Math.floor(Math.max(0, now - atMs) / 60_000);
  if (minutes === 0) return t`less than a minute ago`;
  return plural(minutes, { one: '# minute ago', other: '# minutes ago' });
}

function recentApprovalText(
  kind: AgentApprovalView['body']['kind'],
  ago: string,
): string {
  switch (kind) {
    case 'sendXch':
      return t`You approved another send for this agent ${ago}.`;
    case 'createOffer':
      return t`You approved another offer for this agent ${ago}.`;
    case 'createPartialOffer':
      return t`You approved another partial offer for this agent ${ago}.`;
    default:
      return t`You approved another request like this for this agent ${ago}.`;
  }
}

function Row({ label, children }: { label: ReactNode; children: ReactNode }) {
  return (
    <>
      <dt className='text-muted-foreground'>{label}</dt>
      <dd className='min-w-0 break-words'>{children}</dd>
    </>
  );
}

function Note({ children }: { children: ReactNode }) {
  return (
    <div className='rounded-lg border border-yellow-500/50 bg-yellow-500/10 p-2 text-sm'>
      {children}
    </div>
  );
}

/** Whether the user has had all of `element` in view, by scrolling if it's long. */
function useReadToEnd(element: HTMLElement | null): boolean {
  const [read, setRead] = useState(false);

  useEffect(() => {
    if (!element || read) return;

    const check = () => {
      const { scrollTop, clientHeight, scrollHeight } = element;
      if (scrollTop + clientHeight >= scrollHeight - 2) setRead(true);
    };
    check();
    element.addEventListener('scroll', check);
    window.addEventListener('resize', check);
    return () => {
      element.removeEventListener('scroll', check);
      window.removeEventListener('resize', check);
    };
  }, [element, read]);

  return read;
}

/** Asks the user about one request. Give it the request's ID as its key. */
export function AgentApprovalDialog({
  approval,
  queued,
  approve,
  reject,
  pause,
}: AgentApprovalDialogProps) {
  const [now, setNow] = useState(() => Date.now());
  const [ready, setReady] = useState(false);
  const [request, setRequest] = useState<HTMLElement | null>(null);
  const read = useReadToEnd(request);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const answering = useRef(false);
  const rejectButton = useRef<HTMLButtonElement>(null);
  const requestBody = approval.body;
  const body = toApprovalRequest(requestBody);
  const decision = useApprovalDecision(approval.id, body);
  const granting = requestBody.kind === 'permissionGrants';
  const asked = granting ? requestBody.capabilities : [];

  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 250);
    const delay = window.setTimeout(() => setReady(true), APPROVE_DELAY_MS);
    return () => {
      window.clearInterval(tick);
      window.clearTimeout(delay);
    };
  }, []);

  const answer = async (send: () => Promise<void>) => {
    if (answering.current) return;
    answering.current = true;
    setWorking(true);
    setError(null);

    try {
      await send();
    } catch (error) {
      setError(errorText(error));
    } finally {
      answering.current = false;
      setWorking(false);
    }
  };

  const onApprove = () => {
    const decided = decision.decide();
    if (!ready || !read) return;
    if (decided.error !== null) {
      setError(decided.error);
      return;
    }
    void answer(() => approve(decided));
  };

  const seconds = Math.max(0, Math.ceil((approval.expiresAtMs - now) / 1000));
  const addedAt = new Date(approval.agentCreatedAtMs).toLocaleString();
  const { earlier, similarApprovedAtMs } = approval;
  const earlierAgo = earlier && minutesAgo(earlier.finishedAtMs, now);
  const earlierError = earlier?.error;

  return (
    <Dialog open onOpenChange={(open) => !open && void answer(reject)}>
      <DialogContent
        className='flex flex-col overflow-y-auto'
        closeDisabled={working}
        onInteractOutside={(event) => event.preventDefault()}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          rejectButton.current?.focus();
        }}
      >
        <DialogHeader>
          <Badge variant='secondary' className='w-fit gap-1'>
            <BotIcon className='h-3 w-3' aria-hidden />
            <Trans>AI agent</Trans>
          </Badge>
          <DialogTitle>{approvalTitle(body.kind)}</DialogTitle>
          <DialogDescription>
            {granting ? (
              <Trans>
                These permissions apply to every wallet and network this agent
                can use. They last until you remove them in Settings.
              </Trans>
            ) : (
              <Trans>
                An AI agent is asking to do this with your wallet. Approve it
                only if you expected it.
              </Trans>
            )}
          </DialogDescription>
        </DialogHeader>

        <dl className='grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm'>
          <Row label={<Trans>Agent</Trans>}>
            <span className='font-medium'>{approval.agentName}</span>
            {approval.agentNameShared && (
              <span className='text-muted-foreground'>
                {' '}
                <Trans>(added {addedAt})</Trans>
              </span>
            )}
          </Row>
          <Row
            label={
              granting ? <Trans>Current wallet</Trans> : <Trans>Wallet</Trans>
            }
          >
            {approval.walletName}{' '}
            <span className='text-muted-foreground'>
              ({approval.fingerprint})
            </span>
          </Row>
          <Row
            label={
              granting ? <Trans>Current network</Trans> : <Trans>Network</Trans>
            }
          >
            {approval.network}
          </Row>
        </dl>

        {/* Keep the request readable even if a short window needs to scroll the whole dialog. */}
        <div
          ref={setRequest}
          role='region'
          aria-label={t`What it asks for`}
          tabIndex={0}
          className='-mx-6 min-h-24 flex-auto space-y-4 overflow-y-auto px-6'
        >
          {earlier && (
            <Note>
              {earlier.error === null ? (
                <Trans>
                  You approved the same request {earlierAgo}, and it was done.
                  The agent asks to do it again.
                </Trans>
              ) : !earlier.mayHaveBeenSent ? (
                <Trans>
                  You approved the same request {earlierAgo}, and it failed. The
                  error: {earlierError}
                </Trans>
              ) : (
                <Trans>
                  You approved the same request {earlierAgo}, and it reported an
                  error, but it may still have gone through. Check your
                  transactions first. The error: {earlierError}
                </Trans>
              )}
            </Note>
          )}
          {!earlier && similarApprovedAtMs !== null && (
            <Note>
              {recentApprovalText(
                approval.body.kind,
                minutesAgo(similarApprovedAtMs, now),
              )}
            </Note>
          )}

          <ApprovalBody
            approval={body}
            appName={approval.agentName}
            working={working}
            callerTextLabel={t`Text from the agent`}
            {...decision.inputs}
          />

          {asked.some(({ group }) => group === 'actWithoutAsking') && (
            <Note>
              <Trans>
                The agent could then broadcast signed transactions without
                asking you.
              </Trans>
            </Note>
          )}
          {asked.some(
            ({ group }) => group === 'read' || group === 'lookUpOnline',
          ) && (
            <div className='text-sm text-muted-foreground'>
              <Trans>
                What an agent reads may be sent to the company that runs its AI.
              </Trans>
            </div>
          )}

          {error !== null && (
            <div
              ref={bringIntoView}
              role='alert'
              className='rounded-lg border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive'
            >
              {error}
            </div>
          )}
        </div>

        {!read && (
          <div className='text-center text-sm font-medium'>
            <Trans>There is more to read. Scroll to the end to approve.</Trans>
          </div>
        )}

        <DialogFooter className='flex-wrap items-center gap-y-2'>
          <div className='mr-auto text-xs text-muted-foreground'>
            <Trans>Expires in {seconds}s</Trans>
            {queued > 0 && (
              <div>
                {plural(queued, {
                  one: '# more waiting',
                  other: '# more waiting',
                })}
              </div>
            )}
          </div>
          <Button
            variant='ghost'
            size='sm'
            className='text-destructive'
            disabled={working}
            onClick={() => void answer(pause)}
          >
            <Trans>Reject and pause agent</Trans>
          </Button>
          <Button
            ref={rejectButton}
            variant='outline'
            disabled={working}
            onClick={() => void answer(reject)}
          >
            <Trans>Reject</Trans>
          </Button>
          <Button
            disabled={working || !ready || !read || !decision.canApprove}
            onClick={onApprove}
          >
            <Trans>Approve</Trans>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
