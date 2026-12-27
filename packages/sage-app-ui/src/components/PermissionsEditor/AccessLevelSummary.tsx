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

interface AccessLevelSummaryProps {
  level: AccessLevel;
  /** The capabilities the app's manifest asks for. */
  asked: UserBridgeCapability[];
  capabilityDefinitions: SageAppCapabilityDefinitionView[];
  contactsWebsites: boolean;
}

/** What an app gets at a level, and whether it could send that out. */
export function AccessLevelSummary({
  level,
  asked,
  capabilityDefinitions,
  contactsWebsites,
}: AccessLevelSummaryProps) {
  return (
    <div className='space-y-1 text-sm'>
      <p>{levelSummary(asked, capabilityDefinitions, level)}</p>
      {contactsWebsites ? (
        <p className='text-amber-700 dark:text-amber-300'>
          This app can also contact websites, so it could send out what it
          reads.
        </p>
      ) : null}
    </div>
  );
}
