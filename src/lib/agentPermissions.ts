import type {
  AccessLevel,
  Agent,
  AgentApprovalBody,
  AgentCapabilityGroup,
  AgentCapabilityView,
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
    levels: view.levels,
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
    level: null,
    capabilities: capabilities as string[] as EditorCapability[],
    network: { whitelist: [], whitelistByNetwork: {} },
  };
}

/** What a level lets agents do, to start from when choosing individually. */
export function agentLevelCapabilities(
  level: AccessLevel,
  definitions: AgentCapabilityView[],
): Capability[] {
  return definitionKeys(
    definitions.filter((definition) => definition.levels.includes(level)),
  );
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
  level: AccessLevel | null,
  editedCapabilities: Capability[] | null,
  walletScope: WalletScope,
  canRequestPermissions: boolean,
): boolean {
  return (
    name.trim() !== agent.name ||
    level !== agent.level ||
    walletScope !== agent.walletScope ||
    // With a level, the form's individual choices aren't used.
    (level === null &&
      (editedCapabilities !== null ||
        canRequestPermissions !== agent.canRequestPermissions))
  );
}

export const DEFAULT_AGENT_PORT = 9258;
export const MIN_AGENT_PORT = 1024;
export const MAX_AGENT_PORT = 65535;

// Ports below 1024 need elevated privileges on most systems, so they're not offered.
export function isValidAgentPort(value: string): boolean {
  if (!/^\d+$/.test(value)) return false;
  const port = Number(value);
  return port >= MIN_AGENT_PORT && port <= MAX_AGENT_PORT;
}

/** Where Codex looks for the token, since it can't be passed to its setup command. */
export const AGENT_TOKEN_VARIABLE = 'SAGE_AGENT_TOKEN';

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

// A failed agent load is only worth a toast when the server isn't already showing why it failed.
export function shouldReportAgentLoadError(
  status: { startError: string | null } | null,
): boolean {
  return !status?.startError;
}

// The server only reports a start error while disabled when the agents database couldn't be opened.
export function isAgentStoreUnavailable(
  status: { enabled: boolean; startError: string | null } | null,
): boolean {
  return !!status?.startError && !status.enabled;
}
