/** Far longer than any real pairing URI, which is around 200 characters. */
const MAX_PAIRING_URI_LENGTH = 2048;

export interface PairingUri {
  /** Rebuilt from the checked parts. Holds a secret, so never show or log it. */
  uri: string;
  /** When the site says it expires, in milliseconds since the epoch. */
  expiresAt?: number;
}

/**
 * Checks a WalletConnect v2 pairing URI from an untrusted source. This is
 * stricter than the library, which also takes Base64 and odd prefixes, and puts
 * a URI it can't read in its error message.
 */
export function parsePairingUri(value: string): PairingUri | null {
  if (value.length > MAX_PAIRING_URI_LENGTH) return null;

  const [, topic, query] = /^wc:([0-9a-f]{64})@2\?(.+)$/.exec(value) ?? [];
  if (!topic) return null;

  // A repeated parameter could be read differently here and in the library
  const params = new URLSearchParams(query);
  const known = ['relay-protocol', 'symKey', 'expiryTimestamp'];
  if (known.some((name) => params.getAll(name).length > 1)) return null;

  const symKey = params.get('symKey') ?? '';
  if (params.get('relay-protocol') !== 'irn') return null;
  if (!/^[0-9a-f]{64}$/.test(symKey)) return null;

  // The expiry is left out, so that the library stops listening after five
  // minutes, however far away a site puts it
  const uri = `wc:${topic}@2?relay-protocol=irn&symKey=${symKey}`;

  const expiry = params.get('expiryTimestamp');
  if (expiry === null) return { uri };
  if (!/^\d{1,12}$/.test(expiry)) return null;
  return { uri, expiresAt: Number(expiry) * 1000 };
}
