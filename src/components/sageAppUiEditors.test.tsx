// @vitest-environment jsdom

import type { UserBridgeCapability } from '@/bindings';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import {
  AccessLevelEditor,
  AppPermissionEditor,
  PermissionEditor,
  unavailableLevels,
  WalletScopeEditor,
  withAccessLevel,
} from 'sage-app-ui';
import { afterEach, describe, expect, it, vi } from 'vitest';

afterEach(cleanup);

type EditorProps = Parameters<typeof AppPermissionEditor>[0];
type CapabilityDefinition = EditorProps['capabilityDefinitions'][number];
type GrantInput = Parameters<
  NonNullable<EditorProps['onGrantedPermissionsChange']>
>[0];

const flags = {
  externallyObservable: false,
  accessesSensitiveSecret: false,
  requestableByApp: true,
  userGrantable: true,
};

const definitions: CapabilityDefinition[] = [
  {
    key: 'wallet.get_coins',
    label: 'Read coins',
    description: 'Lists coins.',
    flags,
    levels: ['readOnly', 'transact'],
  },
  {
    key: 'wallet.get_transactions',
    label: 'Read transactions',
    description: 'Lists transactions.',
    flags,
    levels: ['readOnly', 'transact'],
  },
];

const optional: UserBridgeCapability[] = [
  'wallet.get_coins',
  'wallet.get_transactions',
];

function renderEditor(
  props: Partial<Parameters<typeof PermissionEditor>[0]> = {},
) {
  return render(
    <PermissionEditor
      requestedPermissions={{ capabilities: { required: [], optional } }}
      grantedPermissions={{
        level: null,
        capabilities: ['wallet.get_coins'],
        network: { whitelist: [], whitelistByNetwork: {} },
      }}
      capabilityDefinitions={definitions}
      {...props}
    />,
  );
}

describe('access levels', () => {
  const all: CapabilityDefinition[] = [
    ...definitions,
    {
      key: 'wallet.send_xch',
      label: 'Send XCH',
      description: 'Sends XCH.',
      flags,
      levels: ['transact'],
    },
    {
      key: 'storage.persistent_webview',
      label: 'Store data',
      description: 'Stores data.',
      flags,
      levels: null,
    },
  ];
  const granted: GrantInput = {
    level: null,
    capabilities: ['storage.persistent_webview', 'wallet.send_xch'],
    network: { whitelist: [], whitelistByNetwork: {} },
  };

  it("replaces wallet permissions and keeps the ones a level doesn't decide", () => {
    const readOnly = withAccessLevel(
      granted,
      'readOnly',
      { optional: ['wallet.get_coins', 'wallet.send_xch'] },
      all,
    );
    expect(readOnly.level).toBe('readOnly');
    expect(readOnly.capabilities).toEqual([
      'storage.persistent_webview',
      'wallet.get_coins',
    ]);
    // Choosing individually starts from what the level gave.
    expect(withAccessLevel(readOnly, null, {}, all)).toEqual({
      ...readOnly,
      level: null,
    });
  });

  it('keeps what the level gives when another permission changes', () => {
    const app = {
      common: {
        activeSnapshot: {
          manifest: {
            permissions: {
              capabilities: {
                required: ['wallet.get_coins'],
                optional: ['wallet.send_xch', 'storage.persistent_webview'],
              },
              network: {
                whitelist: {
                  required: [],
                  optional: [{ scheme: 'https', host: 'example.com' }],
                },
              },
            },
          },
        },
      },
    } as unknown as EditorProps['app'];
    let grant: GrantInput = {
      ...granted,
      level: 'transact',
      capabilities: ['wallet.get_coins', 'wallet.send_xch'],
    };
    const editor = () => (
      <AppPermissionEditor
        app={app}
        grantedPermissions={grant as EditorProps['grantedPermissions']}
        capabilityDefinitions={all}
        onGrantedPermissionsChange={(next) => {
          grant = next;
        }}
      />
    );
    const { rerender } = render(editor());
    const click = (role: string, name: RegExp) => {
      fireEvent.click(screen.getByRole(role, { name }));
      rerender(editor());
    };

    expect(screen.queryByRole('checkbox', { name: /Send XCH/ })).toBeNull();
    click('button', /Show 2 more/);
    click('checkbox', /Store data/);
    click('button', /HTTPS/);
    expect(grant.level).toBe('transact');
    expect(grant.network.whitelist).toHaveLength(1);
    expect(screen.queryByText(/can also contact websites/)).not.toBeNull();

    click('button', /Choose individually/);
    expect(grant.level).toBeNull();
    expect([...grant.capabilities].sort()).toEqual([
      'storage.persistent_webview',
      'wallet.get_coins',
      'wallet.send_xch',
    ]);
    expect(
      screen.getByRole<HTMLInputElement>('checkbox', { name: /Send XCH/ })
        .checked,
    ).toBe(true);
  });

  function renderApp(
    capabilities: { required?: string[]; optional?: string[] },
    grant: Partial<GrantInput>,
  ) {
    const onChange = vi.fn();
    render(
      <AppPermissionEditor
        app={
          {
            common: {
              activeSnapshot: { manifest: { permissions: { capabilities } } },
            },
          } as unknown as EditorProps['app']
        }
        grantedPermissions={
          { ...granted, ...grant } as EditorProps['grantedPermissions']
        }
        capabilityDefinitions={all}
        onGrantedPermissionsChange={onChange}
      />,
    );
    return onChange;
  }

  it("shows what an app has, apart from what its level allows but it doesn't have", () => {
    const onChange = renderApp(
      { optional: ['wallet.get_coins', 'wallet.send_xch'] },
      { level: 'transact', capabilities: ['wallet.get_coins'] },
    );
    expect(screen.queryByText(/it gets: Read coins\.$/)).not.toBeNull();
    expect(screen.queryByText(/doesn't have: Send XCH\.$/)).not.toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Allow these too' }));
    expect(onChange.mock.lastCall?.[0]).toMatchObject({
      level: 'transact',
      capabilities: ['wallet.get_coins', 'wallet.send_xch'],
    });
  });

  it('warns about websites only if the level gives the app something', () => {
    const network = {
      whitelist: [{ scheme: 'https', host: 'example.com' }],
      whitelistByNetwork: {},
    };
    for (const [capabilities, warns] of [
      [['wallet.get_coins'], true],
      [['storage.persistent_webview'], false],
    ] as const) {
      renderApp(
        { optional: ['wallet.get_coins', 'storage.persistent_webview'] },
        { level: 'readOnly', capabilities: [...capabilities], network },
      );
      const warning = screen.queryByText(/can also contact websites/);
      expect(warning !== null).toBe(warns);
      cleanup();
    }
  });

  it('can leave a level that nothing in the app uses any more', () => {
    const onChange = renderApp(
      { optional: ['storage.persistent_webview'] },
      { level: 'readOnly', capabilities: [] },
    );
    fireEvent.click(
      screen.getByRole('button', { name: 'Choose individually' }),
    );
    expect(onChange.mock.lastCall?.[0].level).toBeNull();
  });

  it("doesn't say an app asks for nothing when its level decides everything", () => {
    // `app.get_capabilities` is given to every app that asks, so it isn't a choice.
    renderApp(
      { required: ['app.get_capabilities', 'wallet.get_coins'] },
      { level: 'readOnly', capabilities: ['wallet.get_coins'] },
    );
    expect(screen.queryByText(/it gets: Read coins/)).not.toBeNull();
    expect(screen.queryByText(/does not request any/)).toBeNull();
  });

  it('says why no level can be used', () => {
    render(
      <AccessLevelEditor
        level={null}
        unavailable={{
          readOnly: 'This app also needs: Send XCH, Read secret key.',
          transact: 'This app also needs: Read secret key.',
        }}
        onLevelChange={vi.fn()}
      />,
    );
    const button = screen.getByRole<HTMLButtonElement>('button', {
      name: 'Use a level',
    });
    expect(button.disabled).toBe(true);
    expect(
      screen.queryByText(/No level is enough.*needs: Read secret key/),
    ).not.toBeNull();
  });

  it('turns off a level that leaves out something the app requires', () => {
    const unavailable = unavailableLevels(
      ['wallet.send_xch', 'storage.persistent_webview'],
      all,
    );
    const onLevelChange = vi.fn();
    render(
      <AccessLevelEditor
        level={null}
        unavailable={unavailable}
        onLevelChange={onLevelChange}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Use a level' }));
    expect(onLevelChange).toHaveBeenCalledWith('transact');

    cleanup();
    render(
      <AccessLevelEditor
        level='transact'
        unavailable={unavailable}
        onLevelChange={onLevelChange}
      />,
    );
    const option = screen.getByRole<HTMLInputElement>('radio', {
      name: 'Read only',
    });
    expect(option.disabled).toBe(true);
    expect(screen.queryByText('This app also needs: Send XCH.')).not.toBeNull();
  });
});

describe('PermissionEditor', () => {
  it('collapses ungranted optional entries by default', () => {
    renderEditor();

    expect(screen.queryByText('Optional permissions')).not.toBeNull();
    expect(screen.queryByText('Read coins')).not.toBeNull();
    expect(screen.queryByText('Read transactions')).toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Show 1 more optional permission' }),
    ).not.toBeNull();
  });

  it('shows every optional entry when not collapsing', () => {
    renderEditor({
      collapseUngrantedOptional: false,
      optionalSectionTitle: 'Capabilities',
    });

    expect(screen.queryByText('Capabilities')).not.toBeNull();
    expect(screen.queryByText('Read transactions')).not.toBeNull();
    expect(screen.queryByRole('button', { name: /Show/ })).toBeNull();
  });
});

describe('WalletScopeEditor', () => {
  const wallets = [{ fingerprint: 7, name: '', emoji: null }];
  const scope = { kind: 'selectedWallets' as const, fingerprints: [7] };

  it('keeps its English defaults', () => {
    render(
      <WalletScopeEditor
        wallets={wallets}
        walletScope={scope}
        onWalletScopeChange={vi.fn()}
      />,
    );

    expect(screen.queryByText('Wallet availability')).not.toBeNull();
    expect(
      screen.queryByText('Choose which wallets can use this app.'),
    ).not.toBeNull();
    expect(screen.queryByText('Wallet 7')).not.toBeNull();
    expect(screen.queryByText('Fingerprint 7')).not.toBeNull();
  });

  it('uses provided labels', () => {
    render(
      <WalletScopeEditor
        wallets={wallets}
        walletScope={scope}
        onWalletScopeChange={vi.fn()}
        labels={{
          heading: 'Wallets',
          description: 'Pick wallets.',
          allWallets: 'Every wallet',
          selectedWallets: 'Only these',
          fingerprint: (f) => `FP ${f}`,
          unnamedWallet: (f) => `Unnamed ${f}`,
        }}
      />,
    );

    expect(screen.queryByText('Wallets')).not.toBeNull();
    expect(screen.queryByText('Pick wallets.')).not.toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Every wallet' }),
    ).not.toBeNull();
    expect(screen.queryByRole('button', { name: 'Only these' })).not.toBeNull();
    expect(screen.queryByText('Unnamed 7')).not.toBeNull();
    expect(screen.queryByText('FP 7')).not.toBeNull();
  });

  it('uses the provided empty text', () => {
    render(
      <WalletScopeEditor
        wallets={[]}
        walletScope={scope}
        onWalletScopeChange={vi.fn()}
        labels={{ noWallets: 'Nothing here.' }}
      />,
    );

    expect(screen.queryByText('Nothing here.')).not.toBeNull();
  });
});
