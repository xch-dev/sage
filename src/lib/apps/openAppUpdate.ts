import { commands } from '@/bindings';
import type { PendingUpdateStatusView } from '@/contexts/AppsContext';

export type PendingAppUpdate = Exclude<
  PendingUpdateStatusView,
  { kind: 'none' }
>;

export async function openAppUpdate(appId: string, update: PendingAppUpdate) {
  if (update.kind === 'readyToApply') {
    await commands.appsApplyAppUpdate(appId, update.manifestHash);
    return;
  }

  // A review click must still open the dialog if permissions have since changed.
  await commands.appsStartSystemApp({
    kind: 'appUpdate',
    mode: 'reviewUpdate',
    appId,
  });
}

export async function openAppPermissionsReview(appId: string) {
  return await commands.appsStartSystemApp({
    kind: 'appUpdate',
    mode: 'reviewPermissions',
    appId,
  });
}
