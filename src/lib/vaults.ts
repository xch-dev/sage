import {
  commands,
  VaultInfo,
  VaultKeyGroup,
  VaultKeyInfo,
  VaultKeyRole,
} from '@/bindings';
import { exportText, ExportType } from '@/lib/exportText';
import { cleanKey, recognizeKey } from '@/lib/walletKey';
import { plural, t } from '@lingui/core/macro';

export const HOUR = 60 * 60;

/** Vault offers expire by default, since one that's taken can hold up a recovery. */
export const VAULT_OFFER_DAYS = 7;

/** Long enough to notice a recovery that somebody else started, and stop it. */
export const DEFAULT_RECOVERY_WAIT_HOURS = 12;

/** A year. */
export const MAX_RECOVERY_WAIT_HOURS = 365 * 24;

/** How long a recovery takes, such as "12 hours". */
export function formatWait(seconds: number): string {
  const minutes = Math.ceil(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;

  if (hours === 0) {
    return plural(rest, { one: '# minute', other: '# minutes' });
  }

  return rest === 0
    ? plural(hours, { one: '# hour', other: '# hours' })
    : t`${hours} h ${rest} min`;
}

/** The recovery wait that was entered, in seconds, or `null` if it's too short, too long or isn't a
 *  number. */
export function parseWait(hours: string): number | null {
  const value = Number(hours);
  if (hours.trim() === '' || !Number.isFinite(value)) return null;
  if (value < 1 || value > MAX_RECOVERY_WAIT_HOURS) return null;
  return Math.round(value * HOUR);
}

export type VaultQuery =
  | { type: 'words' }
  | { type: 'vault_id' }
  | { type: 'launcher_id' }
  | { type: 'address' }
  | { type: 'recovery_kit' }
  /** Several words, but not as many as a recovery key has. */
  | { type: 'some_words'; count: number }
  | { type: 'unknown' };

/** Tells what a vault is being looked up with by its shape. Gives `null` for an empty field. */
export function recognizeVaultQuery(input: string): VaultQuery | null {
  const query = input.trim();
  if (!query) return null;
  if (query.startsWith('{')) return { type: 'recovery_kit' };
  if (/^vault1[0-9a-z]+$/i.test(query)) return { type: 'vault_id' };
  if (/^(0x)?[0-9a-f]{64}$/i.test(query)) return { type: 'launcher_id' };

  const key = recognizeKey(query);
  if (key?.type === 'address') return { type: 'address' };
  if (key?.type === 'seed_phrase') {
    return key.words === 24
      ? { type: 'words' }
      : { type: 'some_words', count: key.words };
  }
  if (key?.type === 'words') return { type: 'some_words', count: key.count };

  return { type: 'unknown' };
}

/** Tidies up what a vault is looked up with the way that it's sent to the backend. */
export function cleanVaultQuery(input: string): string {
  return recognizeVaultQuery(input)?.type === 'words'
    ? cleanKey(input)
    : input.trim();
}

/** Whether the vault's transaction isn't in a block yet, so its address can't be used. */
export function isCreatingVault(vault: VaultInfo | null): boolean {
  return (
    vault?.operation?.kind === 'create' &&
    vault.operation.state !== 'confirming'
  );
}

/** What kind of keys these are and how many of them have to sign. */
export function describeKeys(group: VaultKeyGroup): string {
  const { threshold } = group;
  const count = group.keys.length;
  const kinds = [...new Set(group.keys.map(describeKeyKind))].join(', ');
  return count > 1 ? t`${threshold} of ${count} keys (${kinds})` : kinds;
}

/** How many of these keys have to be entered to sign with them. Sage adds the ones that it has. */
export function countMissingKeys({ keys, threshold }: VaultKeyGroup): number {
  const inSage = keys.filter((key) => key.fingerprint !== null).length;
  return Math.max(1, threshold - inSage);
}

/** Whether a key with this role still does something for the vault. */
export function isCurrentKey(role: VaultKeyRole | null): boolean {
  switch (role) {
    case 'everyday':
    case 'recovery':
    case 'replaced_recovery':
      return true;
    case 'former_recovery':
    case 'none':
    case null:
      return false;
  }
}

export function describeKeyKind(key: VaultKeyInfo): string {
  switch (key.kind) {
    case 'bls':
      return t`Seed phrase key`;
    case 'secp256r1':
      return t`Secure hardware key`;
    case 'secp256k1':
      return t`Ethereum or Bitcoin key`;
    case 'passkey':
      return t`Passkey`;
    case 'vault':
      return t`Another vault`;
  }
}

/** Saves the open vault's recovery kit as a file. Gives whether the user went through with it. */
export async function saveRecoveryKit(name: string): Promise<boolean> {
  const { recovery_kit } = await commands.getVaultRecoveryKit({});
  const fileName = t`${name} recovery kit`.replace(/[\\/:*?"<>|]/g, ' ');
  return exportText(recovery_kit, fileName.trim(), ExportType.JSON);
}

/** Whether Sage has enough of the vault's everyday keys to sign with them. */
export function hasEverydayKeys(vault: VaultInfo): boolean {
  return vault.setup?.everyday.can_sign ?? false;
}

/** Whether adding keys to Sage can be enough to send from the vault, since it can't use every kind. */
export function canAddEverydayKeys({ setup }: VaultInfo): boolean {
  if (!setup) return false;
  const { keys, threshold } = setup.everyday;
  return keys.filter((key) => key.kind === 'bls').length >= threshold;
}

/** Whether these are the same keys, whoever has them. */
export function hasSameKeys(a: VaultKeyGroup, b: VaultKeyGroup): boolean {
  return (
    a.threshold === b.threshold &&
    a.keys.length === b.keys.length &&
    a.keys.every(({ key }) => b.keys.some((other) => other.key === key))
  );
}

/** Whether the vault can send right now. It can't while it's being recovered or changed. */
export function canUseVault(vault: VaultInfo): boolean {
  return (
    vault.state === 'active' &&
    hasEverydayKeys(vault) &&
    !isChangingVault(vault)
  );
}

/** Whether something is being done to the vault that isn't in a block yet. */
export function isChangingVault(vault: VaultInfo): boolean {
  switch (vault.operation?.state) {
    case 'pending':
    case 'waiting':
    case 'needs_key':
      return true;
    default:
      return false;
  }
}

/** Whether the running recovery is about to be over, so there's nothing left to decide about it. */
export function isEndingRecovery({ operation }: VaultInfo): boolean {
  return (
    operation?.state === 'pending' &&
    (operation.kind === 'stop_recovery' || operation.kind === 'finish_recovery')
  );
}

/** Shortens a public key, so that two of them can be told apart. */
export function shortKey(key: string): string {
  return key.length > 12 ? `${key.slice(0, 4)}…${key.slice(-4)}` : key;
}

/** Whether these words or this secret key could be one of a vault's keys. */
export function isPossibleKey(input: string): boolean {
  const type = recognizeKey(input)?.type;
  return type === 'seed_phrase' || type === 'private_key';
}

/** How long is left until a time in seconds, such as "11 h 42 min", or `null` if it's over. */
export function timeLeft(until: number, now: number): string | null {
  return until > now ? formatWait(until - now) : null;
}
