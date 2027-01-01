import {
  Agent,
  AgentCapabilityView,
  AgentServerStatus,
  Capability,
  commands,
  WalletScope,
  WalletInfo,
} from '@/bindings';
import { AgentPermissionsPanel } from '@/components/AgentPermissionsPanel';
import { AgentTokenSetup } from '@/components/AgentTokenSetup';
import { Alert, AlertDescription } from '@/components/ui/alert';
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
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { CustomError } from '@/contexts/ErrorContext';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useErrors } from '@/hooks/useErrors';
import {
  DEFAULT_AGENT_PORT,
  defaultAgentWalletScope,
  hasSelectableWallet,
  hasUnsavedAgentChanges,
  initialAgentCapabilities,
  MIN_AGENT_PORT,
} from '@/lib/agentPermissions';
import { formatTimestamp } from '@/lib/utils';
import { plural, t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useCallback, useEffect, useState } from 'react';
import { ServerControl, ServerPortSetting } from './ServerSettings';
import { SettingItem, SettingsSection } from './SettingsSection';

const REFRESH_INTERVAL_MS = 5000;

function capabilitySummary(count: number) {
  return plural(count, { one: '# capability', other: '# capabilities' });
}

function lastUsedSummary(lastUsedAtMs: number | null) {
  if (!lastUsedAtMs) return t`Never used`;
  const when = formatTimestamp(
    Math.floor(lastUsedAtMs / 1000),
    'short',
    'short',
  );
  return t`Last used ${when}`;
}

function scopeSummary(scope: WalletScope, currentFingerprint?: number) {
  if (scope.kind === 'allWallets') return t`All wallets`;
  if (
    scope.fingerprints.length === 1 &&
    scope.fingerprints[0] === currentFingerprint
  ) {
    return t`This wallet`;
  }
  return plural(scope.fingerprints.length, {
    one: '# wallet',
    other: '# wallets',
  });
}

export function AgentSettings() {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();
  const { wallet } = useWallet();

  const [status, setStatus] = useState<AgentServerStatus | null>(null);
  const [changingServer, setChangingServer] = useState(false);
  const [rpcRunning, setRpcRunning] = useState(false);
  const [agents, setAgents] = useState<Agent[]>([]);
  const [definitions, setDefinitions] = useState<AgentCapabilityView[] | null>(
    null,
  );

  const [dialogOpen, setDialogOpen] = useState(false);
  const [editing, setEditing] = useState<Agent | null>(null);
  const [revoking, setRevoking] = useState<Agent | null>(null);

  const refreshAgents = useCallback(() => {
    commands.agentsListAgents().then(setAgents).catch(addError);
  }, [addError]);

  const refreshStatus = useCallback(
    () => commands.agentsGetServerStatus().then(setStatus).catch(addError),
    [addError],
  );

  // Without the agents database these always fail, and the section already shows the reason.
  const available = status?.available ?? false;
  useEffect(() => {
    if (!available) return;
    commands.agentsListCapabilities().then(setDefinitions).catch(addError);
    refreshAgents();
  }, [addError, available, refreshAgents]);

  useEffect(() => {
    refreshStatus();
    commands
      .getRpcStatus()
      .then((rpc) => setRpcRunning(rpc.running))
      .catch(addError);

    // Agents are used, and the RPC server toggled, outside this component. A failure here was
    // already reported by the first load, so it isn't repeated on every tick.
    const interval = setInterval(() => {
      commands
        .agentsGetServerStatus()
        .then(setStatus)
        .catch(() => undefined);
      commands
        .agentsListAgents()
        .then(setAgents)
        .catch(() => undefined);
      commands
        .getRpcStatus()
        .then((rpc) => setRpcRunning(rpc.running))
        .catch(() => undefined);
    }, REFRESH_INTERVAL_MS);

    return () => clearInterval(interval);
  }, [addError, refreshStatus]);

  // Locks the controls until the new status is in, so a slow stop can't be followed by a start.
  const changeServer = async (
    change: () => Promise<unknown>,
    { verify }: { verify: boolean },
  ) => {
    setChangingServer(true);
    try {
      if (verify && !(await promptIfEnabled())) return;
      await change();
    } catch (error) {
      addError(error as CustomError);
    } finally {
      await refreshStatus();
      setChangingServer(false);
    }
  };

  const setRunOnStartup = (runOnStartup: boolean) =>
    changeServer(() => commands.agentsSetRunOnStartup(runOnStartup), {
      verify: true,
    });

  // Doesn't lock the controls, since clicking one of them is what saves the port.
  const savePort = (port: number) => {
    commands.agentsSetServerPort(port).catch(addError).finally(refreshStatus);
  };

  const setPaused = async (agent: Agent, paused: boolean) => {
    if (!paused && !(await promptIfEnabled())) return;

    try {
      await commands.agentsSetPaused(agent.id, paused);
    } catch (error) {
      addError(error as CustomError);
    }
    refreshAgents();
  };

  const confirmRevoke = async () => {
    if (!revoking) return;
    const id = revoking.id;
    setRevoking(null);
    try {
      await commands.agentsRevokeAgent(id);
      refreshAgents();
    } catch (error) {
      addError(error as CustomError);
    }
  };

  const revokingName = revoking?.name ?? '';
  const running = status !== null && status.runningPort !== null;
  const serverLocked = changingServer || !available;

  return (
    <SettingsSection
      title={t`Agents`}
      description={t`Lets AI agents connect to this wallet over MCP on 127.0.0.1.`}
    >
      <ServerControl
        running={running}
        error={status?.error ?? null}
        disabled={serverLocked}
        onStart={() =>
          changeServer(commands.agentsStartServer, { verify: true })
        }
        onStop={() =>
          changeServer(commands.agentsStopServer, { verify: false })
        }
      />

      {rpcRunning && (
        <div className='p-3'>
          <Alert variant='warning'>
            <AlertDescription>
              <Trans>
                The RPC server is also running. Its certificate on disk bypasses
                agent permissions and approvals, and gives whatever access is
                chosen under RPC Server. With full access, an agent that can
                read your files can send without asking you.
              </Trans>
            </AlertDescription>
          </Alert>
        </div>
      )}

      <SettingItem
        label={t`Run on startup`}
        description={t`Automatically start the agent server when the app launches`}
        control={
          <Switch
            checked={status?.runOnStartup ?? false}
            disabled={serverLocked}
            onCheckedChange={setRunOnStartup}
          />
        }
      />

      <ServerPortSetting
        description={t`The port the agent server listens on. A change applies the next time the server starts, and each agent then needs the new port.`}
        savedPort={status?.port ?? null}
        min={MIN_AGENT_PORT}
        invalidMessage={t`The port must be between ${MIN_AGENT_PORT} and 65535`}
        disabled={serverLocked}
        onSave={savePort}
      />

      <div className='p-3 space-y-3'>
        <div className='flex items-center justify-end'>
          <Button
            size='sm'
            disabled={!available || definitions === null}
            onClick={() => {
              setEditing(null);
              setDialogOpen(true);
            }}
          >
            <Trans>Add agent</Trans>
          </Button>
        </div>
        {agents.length === 0 ? (
          <div className='text-sm text-muted-foreground'>
            <Trans>No agents yet.</Trans>
          </div>
        ) : (
          <div className='space-y-2'>
            {agents.map((agent) => (
              <div
                key={agent.id}
                className='flex flex-col sm:flex-row sm:items-center justify-between gap-2 rounded-md border p-2'
              >
                <div className='min-w-0'>
                  <div className='flex items-center gap-2'>
                    <div className='font-medium truncate'>{agent.name}</div>
                    {agent.paused && (
                      <Badge variant='secondary'>
                        <Trans>Paused</Trans>
                      </Badge>
                    )}
                  </div>
                  <div className='text-sm text-muted-foreground'>
                    {scopeSummary(agent.walletScope, wallet?.fingerprint)}
                    {' · '}
                    {capabilitySummary(agent.capabilities.length)}
                    {' · '}
                    {lastUsedSummary(agent.lastUsedAtMs)}
                  </div>
                </div>
                <div className='flex gap-2'>
                  <Button
                    variant='outline'
                    size='sm'
                    onClick={() => setPaused(agent, !agent.paused)}
                  >
                    {agent.paused ? (
                      <Trans>Resume</Trans>
                    ) : (
                      <Trans>Pause</Trans>
                    )}
                  </Button>
                  <Button
                    variant='outline'
                    size='sm'
                    disabled={definitions === null}
                    onClick={() => {
                      setEditing(agent);
                      setDialogOpen(true);
                    }}
                  >
                    <Trans>Edit</Trans>
                  </Button>
                  <Button
                    variant='destructive'
                    size='sm'
                    onClick={() => setRevoking(agent)}
                  >
                    <Trans>Revoke</Trans>
                  </Button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      <AgentDialog
        open={dialogOpen}
        setOpen={setDialogOpen}
        agent={editing}
        definitions={definitions ?? []}
        runningPort={status?.runningPort ?? null}
        savedPort={status?.port ?? DEFAULT_AGENT_PORT}
        runOnStartup={status?.runOnStartup ?? false}
        onRunOnStartupChange={setRunOnStartup}
        serverLocked={serverLocked}
        currentFingerprint={wallet?.fingerprint}
        onChanged={refreshAgents}
      />

      <Dialog
        open={revoking !== null}
        onOpenChange={(open) => !open && setRevoking(null)}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              <Trans>Revoke agent</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                Revoke {revokingName}? Its token will stop working immediately.
              </Trans>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant='outline' onClick={() => setRevoking(null)}>
              <Trans>Cancel</Trans>
            </Button>
            <Button variant='destructive' onClick={confirmRevoke}>
              <Trans>Revoke</Trans>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </SettingsSection>
  );
}

interface AgentDialogProps {
  open: boolean;
  setOpen: (open: boolean) => void;
  agent: Agent | null;
  definitions: AgentCapabilityView[];
  runningPort: number | null;
  savedPort: number;
  runOnStartup: boolean;
  onRunOnStartupChange: (runOnStartup: boolean) => void;
  serverLocked: boolean;
  currentFingerprint?: number;
  onChanged: () => void;
}

function AgentDialog({
  open,
  setOpen,
  agent,
  definitions,
  runningPort,
  savedPort,
  runOnStartup,
  onRunOnStartupChange,
  serverLocked,
  currentFingerprint,
  onChanged,
}: AgentDialogProps) {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();

  const [name, setName] = useState('');
  // Null until edited, so a new agent follows the definitions even if they load late.
  const [editedCapabilities, setEditedCapabilities] = useState<
    Capability[] | null
  >(null);
  const [walletScope, setWalletScope] = useState<WalletScope>(
    defaultAgentWalletScope(),
  );
  const [canRequest, setCanRequest] = useState(true);
  // Null until the wallets load, so that no wallet is reported missing before then.
  const [wallets, setWallets] = useState<WalletInfo[] | null>(null);
  const [pending, setPending] = useState(false);
  const [token, setToken] = useState<string | null>(null);

  // Reset the form whenever the dialog is opened, and drop the token once it closes.
  useEffect(() => {
    setToken(null);
    if (!open) return;
    setPending(false);
    setName(agent?.name ?? '');
    setEditedCapabilities(null);
    setWalletScope(
      agent ? agent.walletScope : defaultAgentWalletScope(currentFingerprint),
    );
    // The user approves each request, so new agents may ask.
    setCanRequest(agent?.canRequestPermissions ?? true);
    setWallets(null);
    commands
      .getWallets({})
      .then((data) => setWallets(data.wallets))
      .catch(addError);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, agent]);

  const capabilities =
    editedCapabilities ?? initialAgentCapabilities(agent, definitions);
  const loadedWallets = wallets ?? [];
  const walletSelected = hasSelectableWallet(walletScope, loadedWallets);

  const submit = async () => {
    setPending(true);
    try {
      if (!(await promptIfEnabled())) return;
      const edit = {
        name: name.trim(),
        capabilities,
        walletScope,
        canRequestPermissions: canRequest,
      };
      if (agent) {
        await commands.agentsUpdateAgent(agent.id, edit, agent.updatedAtMs);
        onChanged();
        setOpen(false);
      } else {
        const created = await commands.agentsCreateAgent(edit);
        setToken(created.token);
        onChanged();
      }
    } catch (error) {
      addError(error as CustomError);
      // The save may have failed because a wallet was deleted, which changes the saved scope.
      onChanged();
    } finally {
      setPending(false);
    }
  };

  const rotate = async () => {
    if (!agent) return;
    setPending(true);
    try {
      if (!(await promptIfEnabled())) return;
      setToken(await commands.agentsRotateAgentToken(agent.id));
      onChanged();
    } catch (error) {
      addError(error as CustomError);
    } finally {
      setPending(false);
    }
  };

  const agentName = name.trim();
  const valid = agentName.length > 0 && walletSelected;

  return (
    <Dialog open={open} onOpenChange={pending ? undefined : setOpen}>
      <DialogContent
        closeDisabled={pending}
        className='max-h-[90vh] overflow-y-auto'
        // The token is shown once, so a stray Escape or outside click must not dismiss it.
        onEscapeKeyDown={(e) => (pending || token) && e.preventDefault()}
        onInteractOutside={(e) => (pending || token) && e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>
            {token ? (
              <Trans>Connect {agentName}</Trans>
            ) : agent ? (
              <Trans>Edit agent</Trans>
            ) : (
              <Trans>Add agent</Trans>
            )}
          </DialogTitle>
          <DialogDescription>
            {!token ? (
              <Trans>
                Choose which wallets and capabilities this agent can use.
              </Trans>
            ) : agent ? (
              <Trans>
                The old token no longer works. Copy the new one now, because
                Sage can&apos;t show it again.
              </Trans>
            ) : (
              <Trans>
                Copy the setup for your client now. It contains the agent&apos;s
                token, which Sage can&apos;t show again.
              </Trans>
            )}
          </DialogDescription>
        </DialogHeader>

        {token ? (
          <AgentTokenSetup
            token={token}
            runningPort={runningPort}
            savedPort={savedPort}
            runOnStartup={runOnStartup}
            onRunOnStartupChange={onRunOnStartupChange}
            serverLocked={serverLocked}
            agentName={agentName}
            replaced={agent !== null}
          />
        ) : (
          <div className='space-y-4'>
            <div className='space-y-1'>
              <Label htmlFor='agent-name'>
                <Trans>Name</Trans>
              </Label>
              <Input
                id='agent-name'
                disabled={pending}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>

            <AgentPermissionsPanel
              definitions={definitions}
              capabilities={capabilities}
              onCapabilitiesChange={setEditedCapabilities}
              walletScope={walletScope}
              onWalletScopeChange={setWalletScope}
              wallets={loadedWallets}
              disabled={pending}
            />

            <div className='flex items-center justify-between gap-4'>
              <div className='space-y-1'>
                <Label htmlFor='agent-can-request'>
                  <Trans>Can ask for more permissions</Trans>
                </Label>
                <div className='text-sm text-muted-foreground'>
                  <Trans>You approve each request in Sage.</Trans>
                </div>
              </div>
              <Switch
                id='agent-can-request'
                checked={canRequest}
                disabled={pending}
                onCheckedChange={setCanRequest}
              />
            </div>

            {wallets !== null && !walletSelected && (
              <div className='text-sm text-destructive'>
                <Trans>
                  Select at least one wallet, or choose All wallets.
                </Trans>
              </div>
            )}
          </div>
        )}

        <DialogFooter className='gap-2'>
          {token ? (
            <Button variant='outline' onClick={() => setOpen(false)}>
              <Trans>Done</Trans>
            </Button>
          ) : (
            <>
              {agent && (
                <Button
                  variant='outline'
                  disabled={
                    pending ||
                    hasUnsavedAgentChanges(
                      agent,
                      name,
                      editedCapabilities,
                      walletScope,
                      canRequest,
                    )
                  }
                  title={t`Save or cancel your changes before rotating the token.`}
                  onClick={rotate}
                >
                  <Trans>Rotate token</Trans>
                </Button>
              )}
              <Button
                variant='outline'
                disabled={pending}
                onClick={() => setOpen(false)}
              >
                <Trans>Cancel</Trans>
              </Button>
              <Button disabled={!valid || pending} onClick={submit}>
                {agent ? <Trans>Save</Trans> : <Trans>Create</Trans>}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
