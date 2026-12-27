import type {
  Agent,
  AgentCapabilityView,
  Capability,
  WalletScope,
} from '@/bindings';
import { describe, expect, it } from 'vitest';
import {
  agentGrantedPermissions,
  agentLevelCapabilities,
  agentRequestedPermissions,
  defaultAgentWalletScope,
  groupAgentDefinitions,
  hasSelectableWallet,
  hasUnsavedAgentChanges,
  initialAgentCapabilities,
  isAgentStoreUnavailable,
  isValidAgentPort,
  mcpClientSnippets,
  replaceGroupCapabilities,
  shouldReportAgentLoadError,
  toEditorDefinitions,
} from './agentPermissions';

const defA: AgentCapabilityView = {
  key: 'wallet.get_coins',
  label: 'Read coins',
  description: 'Lists coins.',
  externallyObservable: false,
  revealsSecrets: false,
  group: 'read',
  grantedByDefault: true,
  levels: ['readOnly', 'transact'],
};

const defB: AgentCapabilityView = {
  key: 'wallet.get_transactions',
  label: 'Read transactions',
  description: 'Lists transactions.',
  externallyObservable: false,
  revealsSecrets: false,
  group: 'read',
  grantedByDefault: true,
  levels: ['readOnly', 'transact'],
};

function agentWith(capabilities: Capability[]): Agent {
  return {
    id: 'a',
    name: 'agent',
    level: null,
    capabilities,
    walletScope: { kind: 'allWallets' },
    canRequestPermissions: true,
    paused: false,
    createdAtMs: 0,
    updatedAtMs: 0,
    lastUsedAtMs: null,
  };
}

describe('toEditorDefinitions', () => {
  it('adapts agent capabilities to editor definitions the user can grant', () => {
    const [d] = toEditorDefinitions([
      {
        key: 'wallet.get_coins',
        label: 'L',
        description: 'D',
        externallyObservable: true,
        revealsSecrets: false,
        group: 'lookUpOnline',
        grantedByDefault: false,
        levels: ['transact'],
      },
    ]);
    expect(d).toEqual({
      key: 'wallet.get_coins',
      label: 'L',
      description: 'D',
      flags: {
        externallyObservable: true,
        accessesSensitiveSecret: false,
        requestableByApp: true,
        userGrantable: true,
      },
      levels: ['transact'],
    });
  });

  it('marks capabilities that reveal secrets', () => {
    const [d] = toEditorDefinitions([{ ...defA, revealsSecrets: true }]);
    expect(d.flags.accessesSensitiveSecret).toBe(true);
    expect(d.flags.externallyObservable).toBe(false);
  });
});

describe('agentRequestedPermissions', () => {
  it('requests every definition as optional', () => {
    expect(agentRequestedPermissions([defA, defB])).toEqual({
      capabilities: { required: [], optional: [defA.key, defB.key] },
    });
  });
});

describe('agentGrantedPermissions', () => {
  it('grants the capabilities with no network access', () => {
    expect(agentGrantedPermissions(['wallet.get_coins'])).toEqual({
      level: null,
      capabilities: ['wallet.get_coins'],
      network: { whitelist: [], whitelistByNetwork: {} },
    });
  });
});

describe('initialAgentCapabilities', () => {
  it('grants only the defaults to a new agent', () => {
    const unticked = { ...defB, grantedByDefault: false };
    expect(initialAgentCapabilities(null, [defA, unticked])).toEqual([
      defA.key,
    ]);
  });

  it("keeps an existing agent's capabilities", () => {
    expect(
      initialAgentCapabilities(agentWith(['wallet.get_coins']), [defA, defB]),
    ).toEqual(['wallet.get_coins']);
  });
});

describe('groupAgentDefinitions', () => {
  it('orders the groups and leaves out empty ones', () => {
    const online: AgentCapabilityView = { ...defB, group: 'lookUpOnline' };
    expect(groupAgentDefinitions([online, defA])).toEqual([
      { group: 'read', definitions: [defA] },
      { group: 'lookUpOnline', definitions: [online] },
    ]);
  });
});

describe('replaceGroupCapabilities', () => {
  it('changes only the capabilities in the group', () => {
    const held: Capability[] = ['wallet.get_coins', 'wallet.get_transactions'];
    expect(replaceGroupCapabilities(held, [defA], [])).toEqual([
      'wallet.get_transactions',
    ]);
    expect(replaceGroupCapabilities([], [defA], ['wallet.get_coins'])).toEqual([
      'wallet.get_coins',
    ]);
  });
});

describe('defaultAgentWalletScope', () => {
  it('selects the current wallet', () => {
    expect(defaultAgentWalletScope(7)).toEqual({
      kind: 'selectedWallets',
      fingerprints: [7],
    });
  });

  it('selects nothing without a current wallet', () => {
    expect(defaultAgentWalletScope()).toEqual({
      kind: 'selectedWallets',
      fingerprints: [],
    });
  });
});

describe('hasSelectableWallet', () => {
  const wallets = [{ fingerprint: 7 }];

  it('accepts all wallets', () => {
    expect(hasSelectableWallet({ kind: 'allWallets' }, [])).toBe(true);
  });

  it('rejects a scope with only unknown wallets', () => {
    expect(
      hasSelectableWallet(
        { kind: 'selectedWallets', fingerprints: [9] },
        wallets,
      ),
    ).toBe(false);
  });

  it('accepts a scope with a known wallet', () => {
    expect(
      hasSelectableWallet(
        { kind: 'selectedWallets', fingerprints: [7] },
        wallets,
      ),
    ).toBe(true);
  });

  it('rejects an empty selection', () => {
    expect(
      hasSelectableWallet(
        { kind: 'selectedWallets', fingerprints: [] },
        wallets,
      ),
    ).toBe(false);
  });
});

describe('agentLevelCapabilities', () => {
  it('lists only what the level includes', () => {
    const send: AgentCapabilityView = {
      ...defB,
      key: 'wallet.send_xch',
      levels: ['transact'],
    };
    expect(agentLevelCapabilities('readOnly', [defA, send])).toEqual([
      defA.key,
    ]);
    expect(agentLevelCapabilities('transact', [defA, send])).toEqual([
      defA.key,
      send.key,
    ]);
  });
});

describe('hasUnsavedAgentChanges', () => {
  const agent = agentWith(['wallet.get_coins']);
  const scope = agent.walletScope;

  it('is false for the untouched form', () => {
    expect(
      hasUnsavedAgentChanges(agent, 'agent', null, null, scope, true),
    ).toBe(false);
  });

  it('detects a renamed agent', () => {
    expect(
      hasUnsavedAgentChanges(agent, 'renamed', null, null, scope, true),
    ).toBe(true);
  });

  it('detects edited capabilities', () => {
    expect(hasUnsavedAgentChanges(agent, 'agent', null, [], scope, true)).toBe(
      true,
    );
  });

  it('detects a level set on an agent with individual permissions', () => {
    expect(
      hasUnsavedAgentChanges(agent, 'agent', 'readOnly', null, scope, true),
    ).toBe(true);
  });

  it('ignores individual choices for an agent with a level', () => {
    const levelled: Agent = {
      ...agent,
      level: 'readOnly',
      canRequestPermissions: false,
    };
    const unsaved = (level: 'readOnly' | 'transact' | null) =>
      hasUnsavedAgentChanges(levelled, 'agent', level, [], scope, true);
    expect(unsaved('readOnly')).toBe(false);
    expect(unsaved('transact')).toBe(true);
    expect(unsaved(null)).toBe(true);
  });

  it('detects a changed wallet scope', () => {
    const other: WalletScope = { kind: 'selectedWallets', fingerprints: [7] };
    expect(
      hasUnsavedAgentChanges(agent, 'agent', null, null, other, true),
    ).toBe(true);
  });

  it('detects a change to asking for more permissions', () => {
    expect(
      hasUnsavedAgentChanges(agent, 'agent', null, null, scope, false),
    ).toBe(true);
  });
});

describe('isValidAgentPort', () => {
  it('accepts ports from 1024 to 65535', () => {
    expect(isValidAgentPort('1024')).toBe(true);
    expect(isValidAgentPort('9258')).toBe(true);
    expect(isValidAgentPort('65535')).toBe(true);
  });

  it('rejects privileged, out of range and non-numeric ports', () => {
    for (const value of ['', '0', '1023', '65536', '12a', '-1', '9258.5']) {
      expect(isValidAgentPort(value), value).toBe(false);
    }
  });
});

describe('mcpClientSnippets', () => {
  const token = `sage_agent_${'ab'.repeat(32)}`;

  it('builds the Claude Code command for the port and token', () => {
    expect(mcpClientSnippets(token, 9300).claudeCode).toBe(
      `claude mcp add --transport http sage http://127.0.0.1:9300/mcp --header "Authorization: Bearer ${token}"`,
    );
  });

  it('removes the old Claude Code server before adding a replaced token', () => {
    const { claudeCode } = mcpClientSnippets(token, 9300, { replaced: true });
    expect(claudeCode.split('\n')).toEqual([
      'claude mcp remove sage',
      mcpClientSnippets(token, 9300).claudeCode,
    ]);
  });

  it('sets the variable Codex reads the token from, as the shell needs it', () => {
    const add =
      'codex mcp add sage --url http://127.0.0.1:9300/mcp --bearer-token-env-var SAGE_AGENT_TOKEN';
    expect(mcpClientSnippets(token, 9300).codex).toBe(
      `export SAGE_AGENT_TOKEN="${token}"\n${add}`,
    );
    expect(mcpClientSnippets(token, 9300, { windows: true }).codex).toBe(
      `$env:SAGE_AGENT_TOKEN = "${token}"\n${add}`,
    );
  });

  it('builds a JSON client config for the port and token', () => {
    expect(JSON.parse(mcpClientSnippets(token, 9300).json)).toEqual({
      mcpServers: {
        sage: {
          type: 'http',
          url: 'http://127.0.0.1:9300/mcp',
          headers: { Authorization: `Bearer ${token}` },
        },
      },
    });
  });
});

describe('shouldReportAgentLoadError', () => {
  it('stays quiet while the status explains the failure', () => {
    expect(shouldReportAgentLoadError({ startError: 'db locked' })).toBe(false);
  });

  it('reports failures otherwise', () => {
    expect(shouldReportAgentLoadError({ startError: null })).toBe(true);
    expect(shouldReportAgentLoadError(null)).toBe(true);
  });
});

describe('isAgentStoreUnavailable', () => {
  it('is true for a start error while disabled', () => {
    expect(
      isAgentStoreUnavailable({ enabled: false, startError: 'disk full' }),
    ).toBe(true);
  });

  it('is false otherwise', () => {
    expect(
      isAgentStoreUnavailable({ enabled: true, startError: 'address in use' }),
    ).toBe(false);
    expect(isAgentStoreUnavailable({ enabled: false, startError: null })).toBe(
      false,
    );
    expect(isAgentStoreUnavailable(null)).toBe(false);
  });
});
