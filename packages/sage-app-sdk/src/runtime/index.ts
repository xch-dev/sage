import type { SageBridgeVersion } from '../types';
import { createBridgeRuntimeCore } from '../bridge/core';
import type { SageClient } from '../types';
import { createSageClient } from './create-client';
import { debugComms } from '../debug';
import { dispatchRuntimeEvent, isRuntimeEventEnvelope } from './events';

export const SAGE_BRIDGE_VERSION: SageBridgeVersion = 'v1';

type SageWindow = Window &
  typeof globalThis & {
    __SAGE__?: SageClient;
    __SAGE_RUNTIME_BRIDGE_INITIALIZED__?: boolean;
  };

function getSageWindow(): SageWindow {
  return window as SageWindow;
}

export function initSageRuntimeBridge(): boolean {
  const w = getSageWindow();

  if (w.__SAGE__) {
    return true;
  }

  if (w.__SAGE_RUNTIME_BRIDGE_INITIALIZED__) {
    return true;
  }

  const core = createBridgeRuntimeCore({
    version: SAGE_BRIDGE_VERSION,
    invokeCommand: 'apps_invoke_bridge',
    subscribeCommand: 'apps_subscribe_bridge',
    requestIdPrefix: 'sage',
    onEvent(data) {
      debugComms('user:event:raw', data);

      if (!isRuntimeEventEnvelope(data)) {
        console.warn('[Sage SDK] Dropped malformed runtime event:', data);
        return;
      }

      dispatchRuntimeEvent(data);
    },
  });

  if (!core) {
    return false;
  }

  w.__SAGE_RUNTIME_BRIDGE_INITIALIZED__ = true;

  w.__SAGE__ = createSageClient(core);

  return true;
}
