import type {
  Agent,
  AgentApprovalBody,
  AgentCapabilityGroup,
  AgentCapabilityView,
  AgentLauncherCommand,
  Capability,
  WalletScope,
} from '@/bindings';
import type {
  ApprovalBody,
  PermissionEditorProps,
  RequestedPermissionsView,
} from 'sage-app-ui';
import type { ComponentProps } from 'react';

type RustBridgeApprovalRequest = ComponentProps<
  typeof ApprovalBody
>['approval'];
type GrantedPermissions = PermissionEditorProps['grantedPermissions'];
type EditorDefinitions = PermissionEditorProps['capabilityDefinitions'];
// The shared editor is typed with the app bridge's capability keys; the casts between it and
// `Capability` stay in this file.
type EditorCapability = GrantedPermissions['capabilities'][number];

function definitionKeys(definitions: AgentCapabilityView[]): Capability[] {
  return definitions.map((definition) => definition.key as Capability);
}

export function toEditorDefinitions(
  views: AgentCapabilityView[],
): EditorDefinitions {
  return views.map((view) => ({
    key: view.key as EditorCapability,
    label: view.label,
    description: view.description,
    flags: {
      externallyObservable: view.externallyObservable,
      accessesSensitiveSecret: view.revealsSecrets,
      requestableByApp: true,
      userGrantable: true,
    },
  }));
}

export function editorCapabilitiesToAgent(
  capabilities: EditorCapability[],
): Capability[] {
  return capabilities as string[] as Capability[];
}

/** The dialog card for an agent's request, in the types the shared cards use. */
export function toApprovalRequest(
  body: AgentApprovalBody,
): RustBridgeApprovalRequest {
  if (body.kind !== 'permissionGrants') return body;
  return {
    kind: 'permissionGrants',
    capabilities: toEditorDefinitions(body.capabilities).map((definition) => ({
      capability: definition.key as EditorCapability,
      definition,
    })),
    networkWhitelist: [],
  };
}

export function agentRequestedPermissions(
  definitions: AgentCapabilityView[],
): RequestedPermissionsView {
  return {
    capabilities: {
      required: [],
      optional: definitionKeys(definitions) as string[] as EditorCapability[],
    },
  };
}

export function agentGrantedPermissions(
  capabilities: Capability[],
): GrantedPermissions {
  return {
    capabilities: capabilities as string[] as EditorCapability[],
    network: { whitelist: [], whitelistByNetwork: {} },
  };
}

export function initialAgentCapabilities(
  agent: Agent | null,
  definitions: AgentCapabilityView[],
): Capability[] {
  return agent
    ? agent.capabilities
    : definitionKeys(
        definitions.filter((definition) => definition.grantedByDefault),
      );
}

const GROUP_ORDER: AgentCapabilityGroup[] = [
  'read',
  'lookUpOnline',
  'actAsking',
  'actWithoutAsking',
];

// The groups that have something to grant, in the order they're shown.
export function groupAgentDefinitions(
  definitions: AgentCapabilityView[],
): { group: AgentCapabilityGroup; definitions: AgentCapabilityView[] }[] {
  return GROUP_ORDER.map((group) => ({
    group,
    definitions: definitions.filter((definition) => definition.group === group),
  })).filter((entry) => entry.definitions.length > 0);
}

// Each group has its own editor, so a change in one keeps what the others grant.
export function replaceGroupCapabilities(
  capabilities: Capability[],
  group: AgentCapabilityView[],
  next: Capability[],
): Capability[] {
  const keys = new Set(definitionKeys(group));
  return [
    ...capabilities.filter((capability) => !keys.has(capability)),
    ...next.filter((capability) => keys.has(capability)),
  ];
}

export function defaultAgentWalletScope(
  currentFingerprint?: number,
): WalletScope {
  return {
    kind: 'selectedWallets',
    fingerprints: currentFingerprint === undefined ? [] : [currentFingerprint],
  };
}

export function hasSelectableWallet(
  scope: WalletScope,
  wallets: { fingerprint: number }[],
): boolean {
  if (scope.kind === 'allWallets') return true;
  const known = new Set(wallets.map((wallet) => wallet.fingerprint));
  return scope.fingerprints.some((fingerprint) => known.has(fingerprint));
}

export function hasUnsavedAgentChanges(
  agent: Agent,
  name: string,
  editedCapabilities: Capability[] | null,
  walletScope: WalletScope,
  canRequestPermissions: boolean,
): boolean {
  return (
    name.trim() !== agent.name ||
    editedCapabilities !== null ||
    walletScope !== agent.walletScope ||
    canRequestPermissions !== agent.canRequestPermissions
  );
}

export const DEFAULT_AGENT_PORT = 9258;
// Ports below 1024 need elevated privileges on most systems, so they're not offered.
export const MIN_AGENT_PORT = 1024;

/** Where Codex looks for the token, since it can't be passed to its setup command. */
export const AGENT_TOKEN_VARIABLE = 'SAGE_AGENT_TOKEN';

// Where Claude Desktop keeps its config. Its settings no longer have a button that opens it.
export function claudeDesktopConfigPath(platform: string): string {
  const folder =
    platform === 'windows'
      ? '%LOCALAPPDATA%\\Claude-Data\\claude_pzs8sxrjxfjjc\\'
      : platform === 'macos'
        ? '~/Library/Application Support/Claude/'
        : '~/.config/Claude/';
  return `${folder}claude_desktop_config.json`;
}

// The Claude Desktop config, which starts Sage as a program instead of connecting to a port.
export function claudeDesktopConfig(
  token: string,
  launcher: AgentLauncherCommand,
): string {
  const env: Record<string, string> = { [AGENT_TOKEN_VARIABLE]: token };
  if (launcher.root !== null) env.SAGE_ROOT = launcher.root;
  return JSON.stringify(
    {
      mcpServers: {
        sage: { command: launcher.command, args: launcher.args, env },
      },
    },
    null,
    2,
  );
}

export interface McpClientSnippets {
  claudeCode: string;
  codex: string;
  json: string;
}

// The setup snippets shown with a new token. Claude Code won't overwrite a server it already has, so
// a replaced token needs that one removed first.
export function mcpClientSnippets(
  token: string,
  port: number,
  { replaced = false, windows = false } = {},
): McpClientSnippets {
  const url = `http://127.0.0.1:${port}/mcp`;
  const add = `claude mcp add --transport http sage ${url} --header "Authorization: Bearer ${token}"`;
  const setVariable = windows
    ? `$env:${AGENT_TOKEN_VARIABLE} = "${token}"`
    : `export ${AGENT_TOKEN_VARIABLE}="${token}"`;

  return {
    claudeCode: replaced ? `claude mcp remove sage\n${add}` : add,
    codex: `${setVariable}\ncodex mcp add sage --url ${url} --bearer-token-env-var ${AGENT_TOKEN_VARIABLE}`,
    json: JSON.stringify(
      {
        mcpServers: {
          sage: {
            type: 'http',
            url,
            headers: { Authorization: `Bearer ${token}` },
          },
        },
      },
      null,
      2,
    ),
  };
}
