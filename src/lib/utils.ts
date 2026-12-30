import { AssetKind, NftRecord } from '@/bindings';
import { t } from '@lingui/core/macro';
import { bech32m } from 'bech32';
import BigNumber from 'bignumber.js';
import { clsx, type ClassValue } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export function dbg<T>(value: T): T {
  console.log(value);
  return value;
}

export function deepMerge<T>(target: T, source: Partial<T>): T {
  const result = { ...target };

  for (const key in source) {
    if (
      source[key] &&
      typeof source[key] === 'object' &&
      !Array.isArray(source[key])
    ) {
      result[key] = deepMerge(
        (result[key] as Record<string, unknown>) || {},
        source[key] as Record<string, unknown>,
      ) as T[Extract<keyof T, string>];
    } else {
      result[key] = source[key] as T[Extract<keyof T, string>];
    }
  }

  return result;
}

export function emptyNftRecord(nftId: string): NftRecord {
  return {
    launcher_id: nftId,
    name: `${nftId.slice(0, 8)}...${nftId.slice(-4)}`,
    // Nothing is known about the NFT, so it isn't assumed to be append-only.
    metadata_updater_kind: 'unknown',
    icon_url: null,
    collection_id: null,
    collection_name: null,
    minter_did: null,
    owner_did: null,
    visible: false,
    sensitive_content: false,
    created_height: null,
    coin_id: '',
    address: '',
    royalty_address: '',
    royalty_ten_thousandths: 0,
    data_uris: [],
    data_hash: null,
    metadata_uris: [],
    metadata_hash: null,
    license_uris: [],
    license_hash: null,
    edition_number: null,
    edition_total: null,
    created_timestamp: null,
    special_use_type: null,
    display_name: null,
    transaction_id: null,
    offer_id: null,
  };
}
export function getAssetDisplayName(
  name: string | null,
  ticker: string | null,
  kind: AssetKind,
) {
  const upperKind = kind.toUpperCase();
  return (
    name ??
    ticker ??
    (kind === 'token'
      ? t`Unknown CAT`
      : kind === 'option'
        ? 'Untitled Option'
        : t`Untitled ${upperKind}`)
  );
}

export function formatTimestamp(
  timestamp: number | null,
  dateStyle = 'medium',
  timeStyle: string = dateStyle,
): string {
  if (!timestamp) return '';
  const date = new Date(timestamp * 1000); // Convert from Unix timestamp to JavaScript timestamp

  // A timestamp can be further away than a date can represent, such as the
  // expiration of an offer that someone else made.
  if (Number.isNaN(date.getTime())) return t`Date out of range`;
  return new Intl.DateTimeFormat(undefined, {
    dateStyle: dateStyle as 'full' | 'long' | 'medium' | 'short',
    timeStyle: timeStyle as 'full' | 'long' | 'medium' | 'short',
  }).format(date);
}

export function formatAddress(
  address: string,
  chars = 8,
  trailingChars: number = chars,
): string {
  const cleanAddress = address.startsWith('0x') ? address.slice(2) : address;

  if (chars + trailingChars >= cleanAddress.length) {
    return address;
  }

  return `${cleanAddress.slice(0, chars)}...${cleanAddress.slice(-trailingChars)}`;
}

/** A unit price in a fiat currency, with more precision for prices below 1. */
export function formatFiatPrice(price: number, currency: string): string {
  const format = (value: number, options: Intl.NumberFormatOptions) =>
    value.toLocaleString(navigator.language, {
      style: 'currency',
      currency,
      ...options,
    });

  if (price > 0 && price < 0.0001) {
    return `< ${format(0.0001, { maximumFractionDigits: 4 })}`;
  } else if (price > 0 && Number(price.toPrecision(3)) < 1) {
    // At least two digits, so half a dollar reads $0.50 rather than $0.5.
    return format(price, {
      minimumSignificantDigits: 2,
      maximumSignificantDigits: 3,
    });
  } else {
    // The currency's usual decimal places, such as 2 for USD and none for JPY.
    return format(price, {});
  }
}

export function toMojos(amount: string, precision: number): string {
  return BigNumber(amount)
    .multipliedBy(BigNumber(10).pow(precision))
    .toString();
}

export function toDecimal(amount: string | number, precision: number): string {
  return fromMojos(amount, precision).toString();
}

export function fromMojos(
  amount: string | number | BigNumber,
  precision: number,
): BigNumber {
  return BigNumber(amount).dividedBy(BigNumber(10).pow(precision));
}

export interface AddressInfo {
  puzzleHash: string;
  prefix: string;
}

export function toAddress(puzzleHash: string, prefix: string): string {
  return bech32m.encode(
    prefix,
    bech32m.toWords(fromHex(normalizeHex(puzzleHash))),
  );
}

export function addressInfo(address: string): AddressInfo {
  const { words, prefix } = bech32m.decode(address);
  return {
    puzzleHash: toHex(Uint8Array.from(bech32m.fromWords(words))),
    prefix,
  };
}

export function puzzleHash(address: string): string {
  const info = addressInfo(address);
  return info.puzzleHash;
}

export function isValidAddress(address: string, prefix: string): boolean {
  try {
    const info = addressInfo(address);
    return info.puzzleHash.length === 64 && info.prefix === prefix;
  } catch {
    return false;
  }
}

export function isValidUrl(str: string) {
  try {
    // only allow http(s) schemes, not file, ftp, wss etc
    const trimmed = str.trimStart().toLowerCase();
    if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
      const url = new URL(str);
      // since this is used for nft links, we don't want to allow localhost,
      // or 127.0.0.1 to prevent links to local resources
      return (
        url.hostname.toLowerCase() !== 'localhost' &&
        url.hostname !== '127.0.0.1'
      );
    }
  } catch {
    return false;
  }
}

export function isValidAssetId(assetId: string): boolean {
  return /^[a-fA-F0-9]{64}$/.test(assetId);
}

function normalizeHex(hex: string): string {
  return hex.replace(/\s+/g, '').replace(/^0x/i, '');
}

/** An asset ID as the wallet stores it: lower case, without 0x. */
export function normalizeAssetId(assetId: string): string {
  return normalizeHex(assetId).toLowerCase();
}

export function withHexPrefix(hex: string): string {
  const normalized = normalizeHex(hex);
  return '0x' + normalized;
}

const HEX_STRINGS = '0123456789abcdef';
const MAP_HEX: Record<string, number> = {
  '0': 0,
  '1': 1,
  '2': 2,
  '3': 3,
  '4': 4,
  '5': 5,
  '6': 6,
  '7': 7,
  '8': 8,
  '9': 9,
  a: 10,
  b: 11,
  c: 12,
  d: 13,
  e: 14,
  f: 15,
  A: 10,
  B: 11,
  C: 12,
  D: 13,
  E: 14,
  F: 15,
};

export function toHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => HEX_STRINGS[b >> 4] + HEX_STRINGS[b & 15])
    .join('');
}

function fromHex(hex: string): Uint8Array {
  const bytes = new Uint8Array(Math.floor(hex.length / 2));
  let i;
  for (i = 0; i < bytes.length; i++) {
    const a = MAP_HEX[hex[i * 2]];
    const b = MAP_HEX[hex[i * 2 + 1]];
    if (a === undefined || b === undefined) {
      break;
    }
    bytes[i] = (a << 4) | b;
  }
  return i === bytes.length ? bytes : bytes.slice(0, i);
}

export function decodeHexMessage(hexMessage: string): string {
  return new TextDecoder().decode(fromHex(normalizeHex(hexMessage)));
}

export function isHex(str: string): boolean {
  return /^(0x)?[0-9a-fA-F]+$/.test(str);
}

export function utf8ToBytes(value: string): Uint8Array {
  return new TextEncoder().encode(value);
}

export function isValidHexBytes(hex: string): boolean {
  const normalized = normalizeHex(hex);
  return (
    normalized.length % 2 === 0 && /^(?:[0-9a-fA-F]{2})*$/.test(normalized)
  );
}

export function fromHexStrict(hex: string): Uint8Array {
  const normalized = normalizeHex(hex);

  if (!isValidHexBytes(normalized)) {
    throw new Error('Invalid hex bytes');
  }

  return fromHex(normalized);
}

/** Whether the text is shaped like an address, rather than being a label shown in place of one. */
export function isAddress(text: string): boolean {
  return /^[a-z]+1[02-9ac-hj-np-z]{58}$/.test(text);
}
