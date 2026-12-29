import {
  AccessLevel,
  Agent,
  AgentCapabilityView,
  AgentServerStatus,
  Capability,
  commands,
  WalletScope,
  WalletInfo,
} from '@/bindings';
import {
  accessLevelLabel,
  AgentPermissionsPanel,
} from '@/components/AgentPermissionsPanel';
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
  agentLevelCapabilities,
  DEFAULT_AGENT_PORT,
  defaultAgentWalletScope,
  hasSelectableWallet,
  hasUnsavedAgentChanges,
  initialAgentCapabilities,
  isAgentStoreUnavailable,
  isValidAgentPort,
  MAX_AGENT_PORT,
  MIN_AGENT_PORT,
  shouldReportAgentLoadError,
} from '@/lib/agentPermissions';
import { formatTimestamp } from '@/lib/utils';
import { plural, t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useCallback, useEffect, useState } from 'react';
import { ServerStatusIndicator, SettingsSection } from './SettingsSection';

const REFRESH_INTERVAL_MS = 5000;

function accessSummary(agent: Agent) {
  return agent.level ? accessLevelLabel(agent.level) : t`Custom`;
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
  const [savingServer, setSavingServer] = useState(false);
  const [portInput, setPortInput] = useState(String(DEFAULT_AGENT_PORT));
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

  const statusLoaded = status !== null;
  const statusStartError = status?.startError ?? null;

  // Load once the status is known, and again when a start error clears. While one is set, a
  // failure is not toasted because the section already shows the reason.
  useEffect(() => {
    if (!statusLoaded) return;
    const report = shouldReportAgentLoadError({ startError: statusStartError });
    const onError = (error: unknown) => {
      if (report) addError(error as CustomError);
    };
    commands.agentsListCapabilities().then(setDefinitions).catch(onError);
    commands.agentsListAgents().then(setAgents).catch(onError);
  }, [addError, statusLoaded, statusStartError]);

  useEffect(() => {
    commands
      .agentsGetServerStatus()
      .then((s) => {
        setStatus(s);
        setPortInput(String(s.port));
      })
      .catch(addError);
    commands
      .getRpcStatus()
      .then((rpc) => setRpcRunning(rpc.running))
      .catch(addError);

    // Agents are used, and the RPC server toggled, outside this component. A failure here was
    // already reported by the first load, so it isn't repeated on every tick.
    const interval = setInterval(() => {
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
  }, [addError]);

  const portValid = isValidAgentPort(portInput);

  const applySettings = async (enabled: boolean, port: number) => {
    setSavingServer(true);
    try {
      if (enabled && !(await promptIfEnabled())) return;
      setStatus(await commands.agentsSetServerSettings(enabled, port));
    } catch (error) {
      addError(error as CustomError);
      await commands.agentsGetServerStatus().then(setStatus).catch(addError);
    } finally {
      setSavingServer(false);
    }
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

  const port = status?.port ?? DEFAULT_AGENT_PORT;
  const revokingName = revoking?.name ?? '';
  const startError = status?.startError ?? '';
  const storeUnavailable = isAgentStoreUnavailable(status);
  const portChanged =
    status !== null && portValid && Number(portInput) !== port;

  return (
    <SettingsSection title={t`Agents`}>
      <div className='p-3 space-y-3'>
        <div className='flex items-center justify-between gap-4'>
          <ServerStatusIndicator running={status?.running ?? false} />
          <Switch
            checked={status?.enabled ?? false}
            disabled={
              savingServer ||
              status === null ||
              storeUnavailable ||
              (!status.enabled && !portValid)
            }
            onCheckedChange={(checked) =>
              applySettings(checked, portValid ? Number(portInput) : port)
            }
            aria-label={t`Enable agent server`}
          />
        </div>
        <div className='text-sm text-muted-foreground'>
          <Trans>
            Lets AI agents connect to this wallet over MCP on 127.0.0.1.
          </Trans>
        </div>
        <div className='flex items-end gap-2'>
          <div className='space-y-1'>
            <Label htmlFor='agent-port'>
              <Trans>Port</Trans>
            </Label>
            <Input
              id='agent-port'
              disabled={savingServer || status === null}
              className='w-32'
              inputMode='numeric'
              value={portInput}
              onChange={(e) => setPortInput(e.target.value)}
              aria-invalid={!portValid}
            />
          </div>
          {portChanged && (
            <Button
              size='sm'
              disabled={savingServer}
              onClick={() =>
                applySettings(status?.enabled ?? false, Number(portInput))
              }
            >
              <Trans>Apply</Trans>
            </Button>
          )}
        </div>
        {!portValid && (
          <div className='text-sm text-destructive'>
            <Trans>
              Port must be between {MIN_AGENT_PORT} and {MAX_AGENT_PORT}.
            </Trans>
          </div>
        )}
        {status?.startError && (
          <div className='text-sm text-destructive'>
            {status.enabled ? (
              <Trans>
                The agent server couldn&apos;t start: {startError}. Turn it off
                and on again to retry.
              </Trans>
            ) : (
              <Trans>The agent server couldn&apos;t start: {startError}.</Trans>
            )}
          </div>
        )}
        {rpcRunning && (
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
        )}
      </div>

      <div className='p-3 space-y-3'>
        <div className='flex items-center justify-end'>
          <Button
            size='sm'
            disabled={storeUnavailable || definitions === null}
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
                    {accessSummary(agent)}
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
        port={port}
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
  port: number;
  currentFingerprint?: number;
  onChanged: () => void;
}

function AgentDialog({
  open,
  setOpen,
  agent,
  definitions,
  port,
  currentFingerprint,
  onChanged,
}: AgentDialogProps) {
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();

  const [name, setName] = useState('');
  const [level, setLevel] = useState<AccessLevel | null>('readOnly');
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
    setLevel(agent ? agent.level : 'readOnly');
    setEditedCapabilities(null);
    setWalletScope(
      agent ? agent.walletScope : defaultAgentWalletScope(currentFingerprint),
    );
    // Only used without a level. The user approves each request, so new agents may ask.
    setCanRequest(
      !agent || agent.level !== null || agent.canRequestPermissions,
    );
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

  const changeLevel = (next: AccessLevel | null) => {
    if (next === null && level) {
      setEditedCapabilities(agentLevelCapabilities(level, definitions));
    }
    setLevel(next);
  };

  const submit = async () => {
    setPending(true);
    try {
      if (!(await promptIfEnabled())) return;
      const edit = {
        name: name.trim(),
        access: level
          ? { kind: 'level' as const, level }
          : {
              kind: 'custom' as const,
              capabilities,
              canRequestPermissions: canRequest,
            },
        walletScope,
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
            port={port}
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
              level={level}
              onLevelChange={changeLevel}
              replacesIndividual={agent?.level === null}
              capabilities={capabilities}
              onCapabilitiesChange={setEditedCapabilities}
              walletScope={walletScope}
              onWalletScopeChange={setWalletScope}
              wallets={loadedWallets}
              disabled={pending}
            />

            {level === null && (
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
            )}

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
                      level,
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
