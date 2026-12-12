// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createBridgeRuntimeCore } from './core';

const host = vi.hoisted(() => ({
  callback: null as ((message: unknown) => void) | null,
  invoke: vi.fn(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  transformCallback: (callback: (message: unknown) => void) => {
    host.callback = callback;
    return 7;
  },
  invoke: (...args: unknown[]) => host.invoke(...args),
}));

vi.mock('@tauri-apps/api/webview', () => ({
  getCurrentWebview: () => ({ label: 'app-test' }),
}));

// The messages match those in the tests of `bridge_message_script` in
// `crates/sage-apps/src/bridge/event_emit.rs`.
function send(message: unknown) {
  host.callback?.(message);
}

function createCore(onEvent = vi.fn()) {
  const core = createBridgeRuntimeCore({
    version: 'v1',
    invokeCommand: 'apps_invoke_bridge',
    subscribeCommand: 'apps_subscribe_bridge',
    requestIdPrefix: 'sage',
    onEvent,
  });

  if (!core) throw new Error('core was not created');
  return { core, onEvent };
}

/** Answers invoked requests as pending, and returns the ids they were sent with. */
function answerPending() {
  const ids: string[] = [];

  host.invoke.mockImplementation(
    async (command: string, args: { request?: { id: string } }) => {
      if (command === 'apps_subscribe_bridge') return null;
      ids.push(args.request!.id);
      return { kind: 'pending' };
    },
  );

  return ids;
}

describe('createBridgeRuntimeCore', () => {
  beforeEach(() => {
    host.callback = null;
    host.invoke.mockReset();
  });

  it('subscribes before sending requests', async () => {
    let finishSubscribing: (value: null) => void = () => {};
    host.invoke.mockImplementation(async (command: string) => {
      if (command === 'apps_subscribe_bridge') {
        return await new Promise<null>((resolve) => {
          finishSubscribing = resolve;
        });
      }
      return { kind: 'pending' };
    });

    const { core } = createCore();
    expect(host.invoke).toHaveBeenCalledWith('apps_subscribe_bridge', {
      callback: 7,
    });

    void core.callHost('wallet.getAddress');
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(host.invoke).toHaveBeenCalledTimes(1);

    finishSubscribing(null);
    await vi.waitFor(() => expect(host.invoke).toHaveBeenCalledTimes(2));
    expect(host.invoke.mock.calls[1][0]).toBe('apps_invoke_bridge');
  });

  it('does not send a request after it times out waiting for subscription', async () => {
    let finishSubscribing: (value: null) => void = () => {};
    host.invoke.mockImplementation(async (command: string) => {
      if (command === 'apps_subscribe_bridge') {
        return await new Promise<null>((resolve) => {
          finishSubscribing = resolve;
        });
      }
      return { kind: 'pending' };
    });

    const core = createBridgeRuntimeCore({
      version: 'v1',
      invokeCommand: 'apps_invoke_bridge',
      subscribeCommand: 'apps_subscribe_bridge',
      requestIdPrefix: 'sage',
      timeoutMs: 1,
      onEvent: vi.fn(),
    });
    if (!core) throw new Error('core was not created');

    await expect(core.callHost('wallet.sendXch')).rejects.toThrow(
      'timeout for wallet.sendXch',
    );
    finishSubscribing(null);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(host.invoke).toHaveBeenCalledTimes(1);
  });

  it('still sends requests if subscribing fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    host.invoke.mockImplementation(async (command: string) => {
      if (command === 'apps_subscribe_bridge') throw new Error('denied');
      return { kind: 'success', bridgeVersion: 'v1', id: 'x', ok: true };
    });

    const { core } = createCore();
    void core.callHost('wallet.getAddress').catch(() => {});

    await vi.waitFor(() => expect(host.invoke).toHaveBeenCalledTimes(2));
  });

  it('resolves a request answered immediately', async () => {
    host.invoke.mockImplementation(
      async (command: string, args: { request?: { id: string } }) => {
        if (command === 'apps_subscribe_bridge') return null;
        return {
          kind: 'success',
          bridgeVersion: 'v1',
          id: args.request!.id,
          ok: true,
          resultJson: '"xch1abc"',
        };
      },
    );

    const { core } = createCore();
    await expect(core.callHost('wallet.getAddress')).resolves.toBe('xch1abc');
  });

  it('rejects a request answered immediately with an error', async () => {
    host.invoke.mockImplementation(
      async (command: string, args: { request?: { id: string } }) => {
        if (command === 'apps_subscribe_bridge') return null;
        return {
          kind: 'error',
          bridgeVersion: 'v1',
          id: args.request!.id,
          ok: false,
          error: { code: 'too_many_pending_approvals', message: 'busy' },
        };
      },
    );

    const { core } = createCore();
    await expect(core.callHost('wallet.sendXch')).rejects.toThrow('busy');
  });

  it('resolves a pending request from its response message', async () => {
    const ids = answerPending();
    const { core } = createCore();

    const result = core.callHost('wallet.sendXch');
    await vi.waitFor(() => expect(ids).toHaveLength(1));

    send({
      kind: 'response',
      payload: {
        bridgeVersion: 'v1',
        id: ids[0],
        ok: true,
        resultJson: '{"a":1}',
      },
    });

    await expect(result).resolves.toEqual({ a: 1 });
  });

  it('rejects a pending request from an error response', async () => {
    const ids = answerPending();
    const { core } = createCore();

    const result = core.callHost('wallet.sendXch');
    await vi.waitFor(() => expect(ids).toHaveLength(1));

    send({
      kind: 'response',
      payload: {
        bridgeVersion: 'v1',
        id: ids[0],
        ok: false,
        error: { code: 'user_denied', message: 'denied' },
      },
    });

    await expect(result).rejects.toThrow('denied');
  });

  it('ignores responses for other requests or bridge versions', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    const ids = answerPending();
    const { core } = createCore();

    let settled = false;
    const result = core.callHost('wallet.sendXch').finally(() => {
      settled = true;
    });
    await vi.waitFor(() => expect(ids).toHaveLength(1));

    send({
      kind: 'response',
      payload: { bridgeVersion: 'v1', id: 'other', ok: true, resultJson: '1' },
    });
    send({
      kind: 'response',
      payload: { bridgeVersion: 'v2', id: ids[0], ok: true, resultJson: '1' },
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(settled).toBe(false);

    send({
      kind: 'response',
      payload: { bridgeVersion: 'v1', id: ids[0], ok: true, resultJson: '2' },
    });
    await expect(result).resolves.toBe(2);
  });

  it('passes events on and drops malformed messages', () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    vi.spyOn(console, 'error').mockImplementation(() => {});
    answerPending();
    const onEvent = vi
      .fn()
      .mockImplementationOnce(() => {
        throw new Error('handler failed');
      })
      .mockImplementation(() => {});
    createCore(onEvent);

    const event = { type: 'wallet.changed', payload: { x: 1 } };
    send({ kind: 'event', payload: event });
    send({ kind: 'bogus' });
    send(null);
    send({ kind: 'event', payload: event });

    expect(onEvent).toHaveBeenCalledTimes(2);
    expect(onEvent).toHaveBeenLastCalledWith(event);
  });
});
