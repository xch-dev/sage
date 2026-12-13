import type * as Generated from './generated-types';
import type { SageSystemBridgeVersion, SageSystemClient } from './types';
import {
  createBridgeRuntimeCore,
  debugComms,
  getSageClient,
} from 'sage-app-sdk';

export const SAGE_SYSTEM_BRIDGE_VERSION: SageSystemBridgeVersion = 'v1';

type SageSystemWindow = Window &
  typeof globalThis & {
    __SAGE_SYSTEM__?: SageSystemClient;
  };

type SystemRuntimeEventEnvelope<T = unknown> = {
  type: string;
  payload: T;
};

function getSageWindow(): SageSystemWindow {
  return window as SageSystemWindow;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object';
}

function mergeClients<T>(path: string, base: unknown, extension: unknown): T {
  if (!isObject(base) || !isObject(extension)) {
    throw new Error(
      `Cannot merge non-object client namespace: ${path || 'root'}`,
    );
  }

  const result: Record<string, unknown> = { ...base };

  for (const [key, extensionValue] of Object.entries(extension)) {
    const nextPath = path ? `${path}.${key}` : key;
    const baseValue = result[key];

    if (baseValue === undefined) {
      result[key] = extensionValue;
      continue;
    }

    const bothObjects = isObject(baseValue) && isObject(extensionValue);
    const eitherFunction =
      typeof baseValue === 'function' || typeof extensionValue === 'function';

    if (bothObjects && !eitherFunction) {
      result[key] = mergeClients(nextPath, baseValue, extensionValue);
      continue;
    }

    throw new Error(`Duplicate Sage client method: ${nextPath}`);
  }

  return result as T;
}

function isSystemRuntimeEventEnvelope(
  value: unknown,
): value is SystemRuntimeEventEnvelope {
  return (
    isObject(value) && typeof value.type === 'string' && 'payload' in value
  );
}

function dispatchSystemRuntimeEvent(data: SystemRuntimeEventEnvelope) {
  window.dispatchEvent(
    new CustomEvent<SystemRuntimeEventEnvelope>('sage-system:event', {
      detail: data,
    }),
  );

  window.dispatchEvent(
    new CustomEvent<SystemRuntimeEventEnvelope>(
      `sage-system:event:${data.type}`,
      { detail: data },
    ),
  );
}

function onSystemRuntimeEventType<T>(
  type: string,
  handler: (event: T) => void,
): () => void {
  const listener = (event: Event) => {
    const custom = event as CustomEvent<SystemRuntimeEventEnvelope<T>>;
    handler(custom.detail.payload);
  };

  window.addEventListener(
    `sage-system:event:${type}`,
    listener as EventListener,
  );

  return () => {
    window.removeEventListener(
      `sage-system:event:${type}`,
      listener as EventListener,
    );
  };
}

export function initSageSystemRuntimeBridge(): boolean {
  const w = getSageWindow();

  if (w.__SAGE_SYSTEM__) {
    return true;
  }

  const core = createBridgeRuntimeCore({
    version: SAGE_SYSTEM_BRIDGE_VERSION,
    invokeCommand: 'apps_invoke_system_bridge',
    subscribeCommand: 'apps_subscribe_system_bridge',
    requestIdPrefix: 'sage-system',
    onEvent(data) {
      debugComms('system:event:raw', data);

      if (!isSystemRuntimeEventEnvelope(data)) {
        console.warn(
          '[Sage System SDK] Dropped malformed runtime event:',
          data,
        );
        return;
      }

      debugComms('system:event:dispatch', data);
      dispatchSystemRuntimeEvent(data);
    },
  });

  if (!core) {
    return false;
  }

  const callHost = core.callHost;

  void getSageClient()
    .then((userClient) => {
      const systemExtension = {
        runtimeManager: {
          async listRuntimes() {
            return await callHost<Generated.SageAppRuntimeRecordView[]>(
              'runtimeManager.listRuntimes',
            );
          },

          async focusRuntime(input: Generated.RuntimeTargetParams) {
            return await callHost<Generated.SageAppRuntimeRecordView>(
              'runtimeManager.focusTaskbarRuntime',
              input,
            );
          },

          async hideRuntime(input: Generated.RuntimeTargetParams) {
            return await callHost<Generated.SageAppRuntimeRecordView>(
              'runtimeManager.hideRuntime',
              input,
            );
          },

          async killRuntime(input: Generated.RuntimeTargetParams) {
            return await callHost<Generated.SystemKillRuntimeResult>(
              'runtimeManager.killRuntime',
              input,
            );
          },

          async getActiveTaskbarRuntime(): Promise<Generated.SageAppRuntimeRecordView | null> {
            return await callHost<Generated.SageAppRuntimeRecordView | null>(
              'runtimeManager.getActiveTaskbarRuntime',
            );
          },

          async hideSelf() {
            return await callHost<void>('runtimeManager.hideSelf');
          },

          async closeSelf() {
            return await callHost<void>('runtimeManager.closeSelf');
          },

          onRuntimesChanged(
            handler: (
              event: Generated.RuntimeManagerRuntimesChangedEvent,
            ) => void,
          ) {
            return onSystemRuntimeEventType<Generated.RuntimeManagerRuntimesChangedEvent>(
              'runtimeManager.runtimesChanged',
              handler,
            );
          },

          onActiveTaskbarRuntimeChanged(
            handler: (
              event: Generated.RuntimeManagerActiveTaskbarRuntimeChangedEvent,
            ) => void,
          ) {
            return onSystemRuntimeEventType<Generated.RuntimeManagerActiveTaskbarRuntimeChangedEvent>(
              'runtimeManager.activeTaskbarRuntimeChanged',
              handler,
            );
          },
        },

        appInstall: {
          async previewUrl(input: Generated.AppInstallPreviewUrlParams) {
            return await callHost<Generated.AppInstallPreviewUrlResult>(
              'appInstall.previewUrl',
              input,
            );
          },

          async previewZip(input: Generated.AppInstallPreviewZipParams) {
            return await callHost<Generated.AppInstallPreviewZipResult>(
              'appInstall.previewZip',
              input,
            );
          },

          async installUrl(input: Generated.AppInstallInstallUrlParams) {
            return await callHost<Generated.AppInstallInstallResult>(
              'appInstall.installUrl',
              input,
            );
          },

          async installZip(input: Generated.AppInstallInstallZipParams) {
            return await callHost<Generated.AppInstallInstallResult>(
              'appInstall.installZip',
              input,
            );
          },

          onDownloadProgress(
            handler: (event: Generated.AppInstallDownloadProgressEvent) => void,
          ) {
            return onSystemRuntimeEventType<Generated.AppInstallDownloadProgressEvent>(
              'appInstall.downloadProgress',
              handler,
            );
          },
        },

        appUpdate: {
          async getReviewContext(
            input: Generated.AppUpdateGetReviewContextParams,
          ) {
            return await callHost<Generated.AppUpdateReviewContext>(
              'appUpdate.getReviewContext',
              input,
            );
          },

          async applyUpdate(input: Generated.AppUpdateApplyUpdateParams) {
            return await callHost<Generated.AppUpdateApplyUpdateResult>(
              'appUpdate.applyUpdate',
              input,
            );
          },
        },

        capabilities: {
          async listUserDefinitions() {
            return await callHost<Generated.SageAppCapabilityDefinitionView[]>(
              'capabilities.listUserDefinitions',
            );
          },
        },

        appPermissions: {
          async getReviewContext(
            input: Generated.AppPermissionsGetReviewContextParams,
          ) {
            return await callHost<Generated.AppPermissionsReviewContext>(
              'appPermissions.getReviewContext',
              input,
            );
          },

          async applyPermissions(
            input: Generated.AppPermissionsApplyPermissionsParams,
          ) {
            return await callHost<Generated.AppPermissionsApplyPermissionsResult>(
              'appPermissions.applyPermissions',
              input,
            );
          },
        },

        fileSystem: {
          async selectFile(input: Generated.FileSystemSelectFileParams) {
            return await callHost<Generated.FileSystemSelectFileResult>(
              'fileSystem.selectFile',
              input,
            );
          },
        },

        bridgeApprovals: {
          async listPending() {
            return await callHost<Generated.PendingBridgeApprovalView[]>(
              'bridgeApprovals.listPending',
            );
          },

          async resolve(input: Generated.ResolveBridgeApprovalArgs) {
            return await callHost<void>('bridgeApprovals.resolve', input);
          },

          onChanged(
            handler: (event: Generated.BridgeApprovalsChangedEvent) => void,
          ) {
            return onSystemRuntimeEventType<Generated.BridgeApprovalsChangedEvent>(
              'bridgeApprovals.changed',
              handler,
            );
          },
        },

        donations: {
          async getDetails(input: Generated.DonationGetDetailsParams) {
            return await callHost<Generated.DonationDetails>(
              'donations.getDetails',
              input,
            );
          },
        },

        sandbox: {
          async getState() {
            return await callHost<Generated.SandboxStateView>(
              'sandbox.getState',
            );
          },

          async rerunTests() {
            return await callHost<Generated.SandboxStateView>(
              'sandbox.rerunTests',
            );
          },

          onStateChanged(handler: (state: Generated.SandboxStateView) => void) {
            return onSystemRuntimeEventType<Generated.SandboxStateChangedEvent>(
              'sandbox.stateChanged',
              (event) => handler(event.state),
            );
          },
        },
        wallet: {
          async listWallets() {
            return await callHost<Generated.WalletListWalletsResult>(
              'wallet.listWallets',
            );
          },
        },
      };

      w.__SAGE_SYSTEM__ = mergeClients<SageSystemClient>(
        '',
        userClient,
        systemExtension,
      );
    })
    .catch((error: unknown) => {
      console.error('Failed to initialize Sage system client:', error);
    });

  return true;
}

export async function getSageSystemClient(): Promise<SageSystemClient> {
  initSageSystemRuntimeBridge();

  const w = getSageWindow();

  if (w.__SAGE_SYSTEM__) {
    return w.__SAGE_SYSTEM__;
  }

  const started = Date.now();

  while (!w.__SAGE_SYSTEM__) {
    if (Date.now() - started > 5000) {
      throw new Error('Sage system bridge failed to initialize');
    }

    await new Promise((resolve) => window.setTimeout(resolve, 10));
  }

  return w.__SAGE_SYSTEM__;
}
