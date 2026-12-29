// @vitest-environment jsdom

import type { SageAppView } from '@/bindings';
import { TooltipProvider } from '@/components/ui/tooltip';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AppTaskBar } from './AppTaskBar';
import { AppTile } from './AppTile';

vi.mock('@/components/MobileNavSheet', () => ({ MobileNavSheet: () => null }));

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    },
  );
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const name = 'Example App Testnet';
const app = {
  kind: 'user',
  common: {
    identity: { id: 'example' },
    activeSnapshot: { manifest: { name } },
  },
} as SageAppView;

it.each(['tile', 'tab'])(
  'reveals a clipped %s name on hover and focus without opening the app',
  async (kind) => {
    const onOpen = vi.fn();
    render(
      <TooltipProvider delayDuration={0}>
        {kind === 'tile' ? (
          <AppTile
            app={app}
            launchDecision={{
              allowed: true,
              warning: false,
              title: '',
              description: '',
            }}
            onOpen={onOpen}
            onContextMenu={vi.fn()}
          />
        ) : (
          <AppTaskBar
            tabs={[{ app, isActive: false }]}
            activeAppId={null}
            activeAppHasDonation={false}
            onOpenApps={vi.fn()}
            onSelectApp={onOpen}
            onCloseApp={vi.fn()}
            onReorderTabs={vi.fn()}
            onOpenDonation={vi.fn()}
          />
        )}
      </TooltipProvider>,
    );

    const button = screen.getByRole('button', { name: /Example App Testnet/ });
    const label = screen.getByText(name);
    // jsdom has no layout. Shrink the label between interactions.
    Object.defineProperties(label, {
      scrollWidth: { value: 150 },
      clientWidth: { value: 150, writable: true },
    });
    fireEvent.focus(button);
    expect(screen.queryByRole('tooltip')).toBeNull();
    fireEvent.blur(button);

    Object.defineProperty(label, 'clientWidth', { value: 100 });
    fireEvent.pointerMove(button, { pointerType: 'mouse' });
    expect((await screen.findByRole('tooltip')).textContent).toBe(name);
    fireEvent.pointerLeave(button);
    expect(screen.queryByRole('tooltip')).toBeNull();

    fireEvent.focus(button);
    expect((await screen.findByRole('tooltip')).textContent).toBe(name);
    fireEvent.keyDown(button, { key: 'Escape' });
    expect(screen.queryByRole('tooltip')).toBeNull();
    expect(onOpen).not.toHaveBeenCalled();
  },
);
