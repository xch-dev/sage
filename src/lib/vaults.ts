import { commands, VaultInfo, VaultKeyGroup, VaultKeyInfo } from '@/bindings';
import { exportText, ExportType } from '@/lib/exportText';
import { cleanKey, recognizeKey } from '@/lib/walletKey';
import { plural, t } from '@lingui/core/macro';

export const HOUR = 60 * 60;

/** Long enough to notice a recovery that somebody else started, and stop it. */
export const DEFAULT_RECOVERY_WAIT_HOURS = 12;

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

/** The recovery wait that was entered, in seconds, or `null` if it's too short or isn't a number. */
export function parseWait(hours: string): number | null {
  const value = Number(hours);
  if (hours.trim() === '' || !Number.isFinite(value) || value < 1) return null;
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
