import { describe, expect, it } from 'vitest';
import { nextTurn, type WaitingPrompts } from './approvalTurns';

const none: WaitingPrompts = { walletconnect: null, app: false, agent: null };

describe('nextTurn', () => {
  it('puts agents after WalletConnect and apps', () => {
    const all = { walletconnect: 'w', app: true, agent: 'a' };
    expect(nextTurn(null, all)).toEqual({ kind: 'walletconnect', id: 'w' });
    expect(nextTurn(null, { ...all, walletconnect: null })).toEqual({
      kind: 'app',
    });
    expect(nextTurn(null, { ...none, agent: 'a' })).toEqual({
      kind: 'agent',
      id: 'a',
    });
    expect(nextTurn(null, none)).toBeNull();
  });

  it('keeps what is showing until it is answered', () => {
    const agent = nextTurn(null, { ...none, agent: 'a' });
    const waiting = { walletconnect: 'w', app: true, agent: 'a' };
    expect(nextTurn(agent, waiting)).toBe(agent);

    const app = nextTurn(null, { ...none, app: true });
    expect(nextTurn(app, waiting)).toBe(app);
  });

  it('lets others go before the next request of the same agent', () => {
    const first = nextTurn(null, { ...none, agent: 'a' });
    expect(nextTurn(first, { ...none, app: true, agent: 'b' })).toEqual({
      kind: 'app',
    });
  });
});
