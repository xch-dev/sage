// @vitest-environment jsdom

import type { AccessLevel, AgentCapabilityView, Capability } from '@/bindings';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { AgentPermissionsPanel } from './AgentPermissionsPanel';

beforeAll(() => {
  i18n.loadAndActivate({ locale: 'en', messages: {} });
});

afterEach(cleanup);

const definitions: AgentCapabilityView[] = [
  {
    key: 'wallet.get_coins',
    label: 'Read coins',
    description: 'Lists coins.',
    externallyObservable: false,
    revealsSecrets: false,
    group: 'read',
    grantedByDefault: true,
    levels: ['readOnly', 'transact'],
  },
  {
    key: 'wallet.get_transactions',
    label: 'Read transactions',
    description: 'Lists transactions.',
    externallyObservable: false,
    revealsSecrets: false,
    group: 'read',
    grantedByDefault: true,
    levels: ['readOnly', 'transact'],
  },
  {
    key: 'wallet.resolve_handle',
    label: 'Look up handles',
    description: 'Looks up handles.',
    externallyObservable: true,
    revealsSecrets: false,
    group: 'lookUpOnline',
    grantedByDefault: false,
    levels: ['transact'],
  },
];

function renderPanel(
  onCapabilitiesChange = vi.fn(),
  level: AccessLevel | null = null,
  onLevelChange = vi.fn(),
) {
  render(
    <I18nProvider i18n={i18n}>
      <AgentPermissionsPanel
        definitions={definitions}
        level={level}
        onLevelChange={onLevelChange}
        capabilities={['wallet.get_coins'] as Capability[]}
        onCapabilitiesChange={onCapabilitiesChange}
        walletScope={{ kind: 'selectedWallets', fingerprints: [7] }}
        onWalletScopeChange={vi.fn()}
        wallets={[{ fingerprint: 7, name: 'Main', emoji: null }]}
      />
    </I18nProvider>,
  );
  return onCapabilitiesChange;
}

describe('AgentPermissionsPanel', () => {
  it('shows every capability, granted or not', () => {
    renderPanel();

    expect(screen.queryByText('Read coins')).not.toBeNull();
    expect(screen.queryByText('Read transactions')).not.toBeNull();
    expect(screen.queryByRole('button', { name: /Show/ })).toBeNull();
  });

  it('reports capability changes', () => {
    const onCapabilitiesChange = renderPanel();

    fireEvent.click(screen.getByRole('checkbox', { name: /Read coins/ }));

    expect(onCapabilitiesChange).toHaveBeenCalledWith([]);
  });

  it('groups capabilities and keeps the other groups when one changes', () => {
    const onCapabilitiesChange = renderPanel();

    expect(screen.queryByText('Read')).not.toBeNull();
    expect(screen.queryByText('Look up online')).not.toBeNull();
    expect(screen.queryByText('Act without asking')).toBeNull();
    fireEvent.click(screen.getByRole('checkbox', { name: /Look up handles/ }));

    expect(onCapabilitiesChange).toHaveBeenCalledWith([
      'wallet.get_coins',
      'wallet.resolve_handle',
    ]);
  });

  it('replaces the individual permissions with the level that is set', () => {
    const onLevelChange = vi.fn();
    renderPanel(vi.fn(), 'readOnly', onLevelChange);

    expect(screen.queryByText('Read coins')).toBeNull();
    const option = (name: string) =>
      screen.getByRole<HTMLInputElement>('radio', { name });
    expect(option('Read only').checked).toBe(true);
    expect(screen.queryByText(/This agent can't ask for more/)).not.toBeNull();

    fireEvent.click(option('Transact'));
    expect(onLevelChange).toHaveBeenLastCalledWith('transact');
    fireEvent.click(
      screen.getByRole('button', { name: 'Choose individually' }),
    );
    expect(onLevelChange).toHaveBeenLastCalledWith(null);
  });

  it('shows the wallet editor on the Wallets tab', () => {
    renderPanel();

    fireEvent.mouseDown(screen.getByRole('tab', { name: 'Wallets' }));

    expect(
      screen.queryByText('Choose which wallets this agent can use.'),
    ).not.toBeNull();
    expect(screen.queryByText('Main')).not.toBeNull();
  });
});
