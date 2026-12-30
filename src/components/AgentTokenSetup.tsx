import { CopyBox } from '@/components/CopyBox';
import { Alert, AlertDescription } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { CustomError } from '@/contexts/ErrorContext';
import { useErrors } from '@/hooks/useErrors';
import {
  AGENT_TOKEN_VARIABLE,
  mcpClientSnippets,
} from '@/lib/agentPermissions';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { platform } from '@tauri-apps/plugin-os';
import { CopyCheckIcon, CopyIcon } from 'lucide-react';
import { ReactNode, useEffect, useRef, useState } from 'react';

interface AgentTokenSetupProps {
  token: string;
  /** The port the server is on, or null while it's stopped. */
  runningPort: number | null;
  /** The port the server uses the next time it starts. */
  savedPort: number;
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
  agentName,
  replaced,
}: AgentTokenSetupProps) {
  const port = runningPort ?? savedPort;
  const snippets = mcpClientSnippets(token, port, {
    replaced,
    windows: platform() === 'windows',
  });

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
      {savedPort !== port && (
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
      <Tabs defaultValue={/codex/i.test(agentName) ? 'codex' : 'claude-code'}>
        <TabsList
          ref={tabs}
          aria-label={t`Client`}
          className='grid w-full grid-cols-3'
        >
          <TabsTrigger value='claude-code'>Claude Code</TabsTrigger>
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
                Add this to the MCP settings of your client. Some clients use
                different names for these fields.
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

interface SnippetProps {
  intro: ReactNode;
  value: string;
  copyLabel: string;
  note?: ReactNode;
}

function Snippet({ intro, value, copyLabel, note }: SnippetProps) {
  const { addError } = useErrors();
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  const copy = async () => {
    try {
      await writeText(value);
      setCopied(true);
    } catch (error) {
      addError({ kind: 'internal', reason: String(error) } as CustomError);
    }
  };

  return (
    <div className='space-y-3'>
      <p className='text-sm'>{intro}</p>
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
