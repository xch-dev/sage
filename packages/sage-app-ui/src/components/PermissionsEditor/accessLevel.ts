import type {
  AccessLevel,
  SageAppCapabilityDefinitionView,
  SageGrantedPermissionsInput,
  UserBridgeCapability,
} from 'sage-system-app-sdk';
import { ACCESS_LEVELS } from '../AccessLevelEditor';

type RequestedCapabilities = {
  required?: UserBridgeCapability[];
  optional?: UserBridgeCapability[];
};

function definitionOf(
  definitions: SageAppCapabilityDefinitionView[],
  capability: UserBridgeCapability,
) {
  return definitions.find((definition) => definition.key === capability);
}

/** Whether a level decides if an app has the capability, instead of the user. */
export function isLimitedByLevel(
  definitions: SageAppCapabilityDefinitionView[],
  capability: UserBridgeCapability,
): boolean {
  return Boolean(definitionOf(definitions, capability)?.levels);
}

function missingFromLevel(
  required: UserBridgeCapability[],
  definitions: SageAppCapabilityDefinitionView[],
  level: AccessLevel,
): string[] {
  return required.flatMap((capability) => {
    const definition = definitionOf(definitions, capability);
    if (!definition?.levels || definition.levels.includes(level)) return [];
    return [definition.label];
  });
}

/** Why an app that requires these capabilities can't use some levels. */
export function unavailableLevels(
  required: UserBridgeCapability[],
  definitions: SageAppCapabilityDefinitionView[],
): Partial<Record<AccessLevel, string>> {
  return Object.fromEntries(
    ACCESS_LEVELS.flatMap((level) => {
      const missing = missingFromLevel(required, definitions, level);
      if (missing.length === 0) return [];
      return [[level, `This app also needs: ${missing.join(', ')}.`]];
    }),
  );
}

/** What an app that asks for these capabilities gets at a level. */
export function capabilitiesAtLevel(
  asked: UserBridgeCapability[],
  definitions: SageAppCapabilityDefinitionView[],
  level: AccessLevel,
): UserBridgeCapability[] {
  return asked.filter((capability) => {
    const definition = definitionOf(definitions, capability);
    return (
      definition?.flags.userGrantable && definition.levels?.includes(level)
    );
  });
}

export function levelSummary(
  asked: UserBridgeCapability[],
  definitions: SageAppCapabilityDefinitionView[],
  level: AccessLevel,
): string {
  const labels = capabilitiesAtLevel(asked, definitions, level).map(
    (capability) => definitionOf(definitions, capability)?.label,
  );
  return labels.length > 0
    ? `Of what this app asks for, it gets: ${[...new Set(labels)].join(', ')}.`
    : 'This level includes nothing that this app asks for.';
}

/** The grant after picking a level. Individual choices start from what the level gave. */
export function withAccessLevel(
  granted: SageGrantedPermissionsInput,
  level: AccessLevel | null,
  requested: RequestedCapabilities,
  definitions: SageAppCapabilityDefinitionView[],
): SageGrantedPermissionsInput {
  if (level === null) return { ...granted, level };
  const others = granted.capabilities.filter(
    (capability) => !isLimitedByLevel(definitions, capability),
  );
  const wallet = capabilitiesAtLevel(
    [...(requested.required ?? []), ...(requested.optional ?? [])],
    definitions,
    level,
  );
  const capabilities = [...new Set([...others, ...wallet])];
  return {
    ...granted,
    level,
    capabilities: capabilities.sort((a, b) => a.localeCompare(b)),
  };
}
