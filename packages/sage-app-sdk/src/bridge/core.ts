import { invoke, transformCallback } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import {
  RustBridgeErrorResponse,
  RustBridgeInvokeResult,
  RustBridgeResponse,
  RustBridgeSuccessResponse,
} from '../generated-types';
import { debugComms } from '../debug';

const DEFAULT_BRIDGE_REQUEST_TIMEOUT_MS = 3 * 60 * 1000;

export type GenericBridgeRequest = {
  bridgeVersion?: string;
  id: string;
  method: string;
  params?: unknown;
};

export type GenericBridgeSuccessResponse = {
  bridgeVersion: string;
  id: string;
  ok: true;
  result: unknown;
};

export type GenericBridgeErrorResponse = {
  bridgeVersion: string;
  id: string;
  ok: false;
  error: {
    code: string;
    message: string;
  };
};

/**
 * What Sage sends to the app through the callback the bridge subscribed with: the answer to a
 * request that was pending, such as one waiting for the user's approval, or a runtime event.
 */
type BridgeMessage =
  | { kind: 'response'; payload: RustBridgeResponse }
  | { kind: 'event'; payload: unknown };

type PendingBridgeRequest = {
  resolve: (value: unknown) => void;
  reject: (reason?: unknown) => void;
  timeoutId: number;
  method: string;
};

export type BridgeRuntimeCoreConfig = {
  version: string;
  invokeCommand: string;
  /** The command that registers the callback Sage sends pending answers and events through. */
  subscribeCommand: string;
  requestIdPrefix: string;
  timeoutMs?: number;
  /** Called with each runtime event Sage sends. */
  onEvent: (event: unknown) => void;
};

export type BridgeRuntimeCore = {
  pendingRequests: Map<string, PendingBridgeRequest>;
  callHost<T>(method: string, params?: unknown): Promise<T>;
  rejectAllPending(reason: string): void;
};

function isInSageWebview(): boolean {
  try {
    getCurrentWebview();
    return true;
  } catch {
    return false;
  }
}

export function parseJsonOrNull(value: string | null | undefined): unknown {
  if (value == null) {
    return null;
  }

  try {
    return JSON.parse(value);
  } catch (err) {
    console.error('Failed to parse JSON payload from Rust bridge:', err, value);
    return null;
  }
}

export function toSdkBridgeSuccessResponse(
  version: string,
  response: RustBridgeSuccessResponse,
): GenericBridgeSuccessResponse {
  return {
    bridgeVersion: version,
    id: response.id,
    ok: true,
    result: parseJsonOrNull(response.resultJson),
  };
}

export function toSdkBridgeErrorResponse(
  version: string,
  response: RustBridgeErrorResponse,
): GenericBridgeErrorResponse {
  return {
    bridgeVersion: version,
    id: response.id,
    ok: false,
    error: response.error,
  };
}

export function createBridgeRuntimeCore(
  config: BridgeRuntimeCoreConfig,
): BridgeRuntimeCore | null {
  if (!isInSageWebview()) {
    return null;
  }

  const pendingRequests = new Map<string, PendingBridgeRequest>();
  const timeoutMs = config.timeoutMs ?? DEFAULT_BRIDGE_REQUEST_TIMEOUT_MS;

  function handleResponse(response: RustBridgeResponse) {
    debugComms('response', response);

    if (!response || response.bridgeVersion !== config.version) {
      console.warn('[Sage SDK] Dropped malformed bridge response:', response);
      return;
    }

    const pending = pendingRequests.get(response.id);
    if (!pending) {
      console.warn('[Sage SDK] Response for unknown request id:', response);
      return;
    }

    pendingRequests.delete(response.id);
    window.clearTimeout(pending.timeoutId);

    if ('error' in response) {
      pending.reject(
        new Error(response.error?.message || 'Unknown Sage bridge error'),
      );
    } else {
      pending.resolve(parseJsonOrNull(response.resultJson));
    }
  }

  function handleMessage(message: BridgeMessage) {
    if (message?.kind === 'response') {
      handleResponse(message.payload);
    } else if (message?.kind === 'event') {
      try {
        config.onEvent(message.payload);
      } catch (error: unknown) {
        console.error('Failed to dispatch Sage runtime event:', error);
      }
    } else {
      console.warn('[Sage SDK] Dropped malformed bridge message:', message);
    }
  }

  // Requests wait for this, so that an answer which arrives later has somewhere to go.
  const subscribed = invoke<null>(config.subscribeCommand, {
    callback: transformCallback<BridgeMessage>(handleMessage),
  }).catch((error: unknown) => {
    console.error(
      `Failed to subscribe with ${config.subscribeCommand}:`,
      error,
    );
  });

  function rejectAllPending(reason: string) {
    for (const [id, pending] of pendingRequests.entries()) {
      window.clearTimeout(pending.timeoutId);
      pending.reject(new Error(reason));
      pendingRequests.delete(id);
    }
  }

  async function callHost<T>(method: string, params?: unknown): Promise<T> {
    const id = `${config.requestIdPrefix}-${Date.now()}-${Math.random()
      .toString(36)
      .slice(2)}`;
    debugComms('request', { id, method, params });

    return await new Promise<T>((resolve, reject) => {
      const timeoutId = window.setTimeout(() => {
        const pending = pendingRequests.get(id);
        if (!pending) {
          return;
        }

        pendingRequests.delete(id);
        reject(new Error(`timeout for ${method}`));
      }, timeoutMs);

      pendingRequests.set(id, {
        resolve: (value) => resolve(value as T),
        reject,
        timeoutId,
        method,
      });

      void (async () => {
        try {
          await subscribed;

          const request: GenericBridgeRequest = {
            bridgeVersion: config.version,
            id,
            method,
            params,
          };

          const result = await invoke<RustBridgeInvokeResult>(
            config.invokeCommand,
            {
              request: {
                bridgeVersion: request.bridgeVersion ?? null,
                id: request.id,
                method: request.method,
                paramsJson:
                  request.params === undefined
                    ? null
                    : JSON.stringify(request.params),
              },
            },
          );
          debugComms('invoke-result', result);

          if (result.kind === 'success' || result.kind === 'error') {
            pendingRequests.delete(id);
            window.clearTimeout(timeoutId);
            if (result.kind === 'success') {
              const response = toSdkBridgeSuccessResponse(
                config.version,
                result,
              );
              resolve(response.result as T);
            } else {
              const response = toSdkBridgeErrorResponse(config.version, result);
              reject(new Error(response.error.message));
            }
          }
        } catch (error: unknown) {
          debugComms('request-error', { id, method, error });
          const pending = pendingRequests.get(id);
          if (!pending) {
            return;
          }

          pendingRequests.delete(id);
          window.clearTimeout(timeoutId);
          reject(error instanceof Error ? error : new Error(String(error)));
        }
      })();
    });
  }

  return {
    pendingRequests,
    callHost,
    rejectAllPending,
  };
}
