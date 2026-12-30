import type {
  AccessLevel,
  SageAppCapabilityDefinitionView,
  SageGrantedPermissionsInput,
  UserBridgeCapability,
} from 'sage-system-app-sdk';
import { levelSummary } from './accessLevel';

export function reachesWebsites(
  network: SageGrantedPermissionsInput['network'] | undefined,
): boolean {
  return (
    (network?.whitelist?.length ?? 0) > 0 ||
    Object.values(network?.whitelistByNetwork ?? {}).some(
      (entries) => (entries?.length ?? 0) > 0,
    )
  );
}

export function WebsiteWarning() {
  return (
    <p className='text-sm text-amber-700 dark:text-amber-300'>
      This app can also contact websites, so it could send out what it reads.
    </p>
  );
}

interface AccessLevelSummaryProps {
  level: AccessLevel;
  /** The capabilities the app's manifest asks for. */
  asked: UserBridgeCapability[];
  /** The capabilities the app has, or will have once this is saved. */
  held: UserBridgeCapability[];
  capabilityDefinitions: SageAppCapabilityDefinitionView[];
  contactsWebsites: boolean;
  /** Gives the app the rest of what it asks for at this level. */
  onAllowMissing?: () => void;
}

/** What an app gets at a level, and whether it could send that out. */
export function AccessLevelSummary({
  level,
  asked,
  held,
  capabilityDefinitions,
  contactsWebsites,
  onAllowMissing,
}: AccessLevelSummaryProps) {
  const { gets, missing, hasAny } = levelSummary(
    asked,
    held,
    capabilityDefinitions,
    level,
  );

  return (
    <div className='space-y-1 text-sm'>
      <p>{gets}</p>
      {missing ? (
        <div className='space-y-2 py-1'>
          <p>It also asks for, but doesn't have: {missing}.</p>
          {onAllowMissing ? (
            <button
              type='button'
              onClick={onAllowMissing}
              className='rounded-lg border border-border px-3 py-1.5 font-medium transition-colors hover:bg-muted'
            >
              Allow these too
            </button>
          ) : null}
        </div>
      ) : null}
      {contactsWebsites && hasAny ? <WebsiteWarning /> : null}
    </div>
  );
}
