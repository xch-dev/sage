import { AgentLauncherCommand, commands } from '@/bindings';
import { CopyBox } from '@/components/CopyBox';
import { Alert, AlertDescription } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { CustomError } from '@/contexts/ErrorContext';
import { useErrors } from '@/hooks/useErrors';
import {
  AGENT_TOKEN_VARIABLE,
  claudeDesktopConfig,
  claudeDesktopConfigPath,
  mcpClientSnippets,
} from '@/lib/agentPermissions';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { platform } from '@tauri-apps/plugin-os';
import { CheckIcon, CopyCheckIcon, CopyIcon, DownloadIcon } from 'lucide-react';
import { ReactNode, useEffect, useRef, useState } from 'react';

interface AgentTokenSetupProps {
  token: string;
  /** The port the server is on, or null while it's stopped. */
  runningPort: number | null;
  /** The port the server uses the next time it starts. */
  savedPort: number;
  runOnStartup: boolean;
  onRunOnStartupChange: (runOnStartup: boolean) => void;
  /** Whether the server's settings can't be changed now. */
  serverLocked: boolean;
  /** Picks the client to show first. */
  agentName: string;
  /** Whether the token replaces one that a client is already set up with. */
  replaced: boolean;
}

/** How to connect a client with a token that is shown only now. */
export function AgentTokenSetup({
  token,
  runningPort,
  savedPort,
  runOnStartup,
  onRunOnStartupChange,
  serverLocked,
  agentName,
  replaced,
}: AgentTokenSetupProps) {
  const port = runningPort ?? savedPort;
  const snippets = mcpClientSnippets(token, port, {
    replaced,
    windows: platform() === 'windows',
  });

  const configPath = claudeDesktopConfigPath(platform());

  const [client, setClient] = useState(() => initialClient(agentName));
  const [launcher, setLauncher] = useState<AgentLauncherCommand | null>(null);
  const [launcherError, setLauncherError] = useState<string | null>(null);
  useEffect(() => {
    commands
      .agentsGetLauncherCommand()
      .then(setLauncher)
      .catch((error: CustomError) => setLauncherError(error.reason));
  }, []);

  // Claude Desktop installs extensions on macOS and Windows.
  const desktopExtension = platform() !== 'linux';
  const desktopConfig = (launcher: AgentLauncherCommand) => (
    <Snippet
      intro={
        <>
          {replaced ? (
            <Trans>
              Open {configPath} in a text editor. Replace the sage entry with
              this one, and keep the rest.
            </Trans>
          ) : (
            <Trans>
              Open {configPath} in a text editor and add this. If the file
              doesn&apos;t exist, create it. If it already has mcpServers, add
              only the sage entry to it.
            </Trans>
          )}
          {platform() === 'windows' && (
            <>
              {' '}
              <Trans>
                If that folder doesn&apos;t exist, look in %APPDATA%\Claude
                instead.
              </Trans>
            </>
          )}
        </>
      }
      value={claudeDesktopConfig(token, launcher)}
      copyLabel={t`Copy config`}
      note={
        <Trans>
          Then quit Claude Desktop completely and open it again, because closing
          its window isn&apos;t enough. It starts Sage in the background to
          connect, but you still need to open Sage yourself.
        </Trans>
      }
    />
  );

  // Offered only if it was off at first, so that the switch stays after it's turned on.
  const offerStartup = useRef(!runOnStartup).current;

  // Otherwise focus lands on Done or Close, where a stray Enter would lose the token.
  const tabs = useRef<HTMLDivElement>(null);
  useEffect(() => {
    tabs.current
      ?.querySelector<HTMLElement>('[role=tab][data-state=active]')
      ?.focus();
  }, []);

  return (
    <div className='min-w-0 space-y-5'>
      {runningPort === null && (
        <Alert variant='warning'>
          <AlertDescription>
            <Trans>
              The agent server is stopped. Start it before you connect your
              client.
            </Trans>
          </AlertDescription>
        </Alert>
      )}
      {client !== 'claude-desktop' && savedPort !== port && (
        <Alert variant='warning'>
          <AlertDescription>
            <Trans>
              The agent server moves from port {port} to {savedPort} the next
              time it starts. This setup uses {port}, so change the port in your
              client then.
            </Trans>
          </AlertDescription>
        </Alert>
      )}
      {offerStartup && (
        <div className='flex items-center justify-between gap-4 rounded-md border p-3'>
          <div className='space-y-1'>
            <Label htmlFor='agent-run-on-startup'>
              <Trans>Run on startup</Trans>
            </Label>
            <div className='text-sm text-muted-foreground'>
              <Trans>
                Start the agent server whenever Sage opens, so that agents can
                connect without you starting it each time.
              </Trans>
            </div>
          </div>
          <Switch
            id='agent-run-on-startup'
            checked={runOnStartup}
            disabled={serverLocked}
            onCheckedChange={onRunOnStartupChange}
          />
        </div>
      )}
      <Tabs value={client} onValueChange={setClient}>
        <TabsList
          ref={tabs}
          aria-label={t`Client`}
          className='grid h-auto w-full grid-cols-2 sm:grid-cols-4'
        >
          <TabsTrigger value='claude-code'>Claude Code</TabsTrigger>
          <TabsTrigger value='claude-desktop'>Claude Desktop</TabsTrigger>
          <TabsTrigger value='codex'>Codex</TabsTrigger>
          <TabsTrigger value='other'>
            <Trans>Other</Trans>
          </TabsTrigger>
        </TabsList>

        <TabsContent value='claude-code' className='mt-4'>
          <Snippet
            intro={
              <Trans>Run this in the folder where you use Claude Code.</Trans>
            }
            value={snippets.claudeCode}
            copyLabel={replaced ? t`Copy commands` : t`Copy command`}
          />
        </TabsContent>
        <TabsContent value='claude-desktop' className='mt-4'>
          {launcher &&
            (desktopExtension ? (
              <div className='space-y-4'>
                <DesktopExtension replaced={replaced} />
                <details className='space-y-3'>
                  <summary className='cursor-pointer text-sm text-muted-foreground'>
                    <Trans>Use the config file instead</Trans>
                  </summary>
                  {desktopConfig(launcher)}
                </details>
              </div>
            ) : (
              desktopConfig(launcher)
            ))}
          {launcherError && (
            <Alert variant='warning'>
              <AlertDescription>{launcherError}</AlertDescription>
            </Alert>
          )}
        </TabsContent>
        <TabsContent value='codex' className='mt-4'>
          <Snippet
            intro={
              <Trans>Run this, then start Codex in the same terminal.</Trans>
            }
            value={snippets.codex}
            copyLabel={t`Copy commands`}
            note={
              <Trans>
                Codex reads the token from {AGENT_TOKEN_VARIABLE} each time it
                starts. To use it in other terminals, add the first line to your
                shell profile.
              </Trans>
            }
          />
        </TabsContent>
        <TabsContent value='other' className='mt-4'>
          <Snippet
            intro={
              <Trans>
                For clients that connect to a URL. Add this to your
                client&apos;s MCP settings. Some clients use different names for
                these fields. If yours starts its servers as programs instead,
                use the config file under Claude Desktop.
              </Trans>
            }
            value={snippets.json}
            copyLabel={t`Copy config`}
          />
        </TabsContent>
      </Tabs>

      <div className='space-y-1.5'>
        <Label htmlFor='agent-token'>
          <Trans>Token only</Trans>
        </Label>
        <CopyBox id='agent-token' title={t`Token only`} value={token} />
      </div>
    </div>
  );
}

function initialClient(agentName: string) {
  if (/codex/i.test(agentName)) return 'codex';
  return /desktop/i.test(agentName) ? 'claude-desktop' : 'claude-code';
}

/** Saves the extension, which has the path to Sage but not the token. */
function DesktopExtension({ replaced }: { replaced: boolean }) {
  const { addError } = useErrors();
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useBriefly();

  const save = async () => {
    setSaving(true);
    try {
      if (await commands.agentsSaveDesktopExtension()) setSaved();
    } catch (error) {
      addError(error as CustomError);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className='space-y-3'>
      {replaced ? (
        <>
          <p className='text-sm'>
            <Trans>
              If Claude Desktop already has the Sage extension, open Settings →
              Plugins → Sage there and replace its token with the one below. If
              you used the config file, replace the sage entry in it instead.
            </Trans>
          </p>
          <p className='text-sm'>
            <Trans>
              If you moved Sage, uninstall the old extension in Claude Desktop
              first. If you moved Sage or haven&apos;t installed the extension
              yet, follow these steps:
            </Trans>
          </p>
        </>
      ) : (
        <p className='text-sm'>
          <Trans>
            Already have the Sage extension in Claude Desktop? Open Settings →
            Plugins → Sage there and replace its token with the one below. It
            then uses this agent instead of the old one. If you moved Sage,
            uninstall the old extension in Claude Desktop first, then follow
            these steps:
          </Trans>
        </p>
      )}
      <p className='text-sm'>
        <Trans>
          Save the extension. In Claude Desktop, open Settings → Desktop app and
          click Manage next to Extensions. Then open Advanced settings, click
          Install extension and choose the file. On a Mac, you can open the file
          instead. Claude Desktop asks for a token. Paste the one below before
          you close this.
        </Trans>
      </p>
      <Button className='w-full' onClick={save} disabled={saving}>
        {saved ? (
          <CheckIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        ) : (
          <DownloadIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        )}
        <span aria-live='polite'>
          {saved ? <Trans>Saved</Trans> : <Trans>Save extension</Trans>}
        </span>
      </Button>
      <p className='text-sm text-muted-foreground'>
        <Trans>
          Claude Desktop starts Sage in the background to connect, but you still
          need to open Sage yourself. If you move Sage later, rotate this
          agent&apos;s token to see this again, and reinstall the extension.
        </Trans>
      </p>
    </div>
  );
}

/** A flag that turns itself off again. */
function useBriefly() {
  const [on, setOn] = useState(false);

  useEffect(() => {
    if (!on) return;
    const timer = setTimeout(() => setOn(false), 2000);
    return () => clearTimeout(timer);
  }, [on]);

  return [on, () => setOn(true)] as const;
}

interface SnippetProps {
  intro: ReactNode;
  value: string;
  copyLabel: string;
  note?: ReactNode;
}

function Snippet({ intro, value, copyLabel, note }: SnippetProps) {
  const { addError } = useErrors();
  const [copied, setCopied] = useBriefly();

  const copy = async () => {
    try {
      await writeText(value);
      setCopied();
    } catch (error) {
      addError({ kind: 'internal', reason: String(error) } as CustomError);
    }
  };

  return (
    <div className='space-y-3'>
      <p className='text-sm break-words'>{intro}</p>
      <pre className='select-text whitespace-pre-wrap wrap-anywhere rounded-md border bg-muted/50 p-3 font-mono text-xs leading-relaxed'>
        {value}
      </pre>
      <Button className='w-full' onClick={copy}>
        {copied ? (
          <CopyCheckIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        ) : (
          <CopyIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        )}
        <span aria-live='polite'>
          {copied ? <Trans>Copied</Trans> : copyLabel}
        </span>
      </Button>
      {note && <p className='text-sm text-muted-foreground'>{note}</p>}
    </div>
  );
}
