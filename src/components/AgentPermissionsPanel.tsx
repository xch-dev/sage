import type {
  AccessLevel,
  AgentCapabilityGroup,
  AgentCapabilityView,
  Capability,
  WalletScope,
} from '@/bindings';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import {
  agentGrantedPermissions,
  agentRequestedPermissions,
  editorCapabilitiesToAgent,
  groupAgentDefinitions,
  replaceGroupCapabilities,
  toEditorDefinitions,
} from '@/lib/agentPermissions';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { useMemo } from 'react';
import {
  AccessLevelEditor,
  PermissionEditor,
  WalletScopeEditor,
  type WalletScopeEditorWallet,
} from 'sage-app-ui';

interface AgentPermissionsPanelProps {
  definitions: AgentCapabilityView[];
  level: AccessLevel | null;
  onLevelChange: (level: AccessLevel | null) => void;
  replacesIndividual?: boolean;
  capabilities: Capability[];
  onCapabilitiesChange: (capabilities: Capability[]) => void;
  walletScope: WalletScope;
  onWalletScopeChange: (scope: WalletScope) => void;
  wallets: WalletScopeEditorWallet[];
  disabled?: boolean;
}

function groupTitle(group: AgentCapabilityGroup): string {
  switch (group) {
    case 'read':
      return t`Read`;
    case 'lookUpOnline':
      return t`Look up online`;
    case 'actAsking':
      return t`Act, asks you each time`;
    case 'actWithoutAsking':
      return t`Act without asking`;
  }
}

export function accessLevelLabel(level: AccessLevel): string {
  switch (level) {
    case 'readOnly':
      return t`Read only`;
    case 'transact':
      return t`Transact`;
  }
}

export function AgentPermissionsPanel({
  definitions,
  level,
  onLevelChange,
  replacesIndividual = false,
  capabilities,
  onCapabilitiesChange,
  walletScope,
  onWalletScopeChange,
  wallets,
  disabled = false,
}: AgentPermissionsPanelProps) {
  const groups = useMemo(
    () =>
      groupAgentDefinitions(definitions).map((entry) => ({
        ...entry,
        requested: agentRequestedPermissions(entry.definitions),
        editorDefinitions: toEditorDefinitions(entry.definitions),
      })),
    [definitions],
  );
  const granted = useMemo(
    () => agentGrantedPermissions(capabilities),
    [capabilities],
  );

  return (
    <Tabs defaultValue='permissions'>
      <TabsList>
        <TabsTrigger value='permissions'>
          <Trans>Permissions</Trans>
        </TabsTrigger>
        <TabsTrigger value='wallets'>
          <Trans>Wallets</Trans>
        </TabsTrigger>
      </TabsList>

      <TabsContent value='permissions' className='pt-2'>
        <div className='space-y-4'>
          <p className='text-sm text-muted-foreground'>
            <Trans>
              Whatever an agent reads may be sent to the company that runs its
              AI model.
            </Trans>
          </p>
          <AccessLevelEditor
            level={level}
            onLevelChange={onLevelChange}
            replaces={replacesIndividual}
            disabled={disabled}
            labels={{
              heading: t`Access`,
              useLevel: t`Use a level`,
              chooseIndividually: t`Choose individually`,
              readOnly: accessLevelLabel('readOnly'),
              readOnlyDescription: t`See balances, coins, transactions, public keys, saved token names, handles Sage already verified and your address book.`,
              transact: accessLevelLabel('transact'),
              transactDescription: t`Also send, sign, make offers and look up handles online. Sage asks you each time, except to look up a handle or broadcast a transaction that is already signed.`,
              fixed: t`This agent can't ask for more. Only you can change its access.`,
              replaces: t`Saving replaces the permissions you chose individually.`,
            }}
          />
          {level === null && groups.length === 0 && (
            <p className='text-sm text-muted-foreground'>
              <Trans>No permissions are available.</Trans>
            </p>
          )}
          {(level === null ? groups : []).map((entry) => (
            <PermissionEditor
              key={entry.group}
              requestedPermissions={entry.requested}
              grantedPermissions={granted}
              capabilityDefinitions={entry.editorDefinitions}
              onGrantedPermissionsChange={(next) =>
                onCapabilitiesChange(
                  replaceGroupCapabilities(
                    capabilities,
                    entry.definitions,
                    editorCapabilitiesToAgent(next.capabilities),
                  ),
                )
              }
              editable={!disabled}
              collapseUngrantedOptional={false}
              optionalSectionTitle={groupTitle(entry.group)}
            />
          ))}
        </div>
      </TabsContent>

      <TabsContent value='wallets' className='pt-2'>
        <WalletScopeEditor
          wallets={wallets}
          walletScope={walletScope}
          disabled={disabled}
          onWalletScopeChange={onWalletScopeChange}
          labels={{
            heading: t`Wallet access`,
            description: t`Choose which wallets this agent can use.`,
            allWallets: t`All wallets`,
            selectedWallets: t`Selected wallets only`,
            noWallets: t`No wallets found.`,
            fingerprint: (fingerprint) => t`Fingerprint ${fingerprint}`,
            unnamedWallet: (fingerprint) => t`Wallet ${fingerprint}`,
          }}
        />
      </TabsContent>
    </Tabs>
  );
}
