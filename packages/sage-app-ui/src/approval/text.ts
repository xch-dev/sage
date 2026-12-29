/** The text a hex string encodes, or null unless it's printable ASCII. */
export function decodeHexText(hex: string): string | null {
  if (!/^(?:[0-9a-fA-F]{2})+$/.test(hex)) return null;

  const bytes = new Uint8Array(
    hex.match(/.{2}/g)?.map((byte) => Number.parseInt(byte, 16)) ?? [],
  );

  try {
    const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    return /^[\t\n\r\x20-\x7e]*$/.test(text) ? text : null;
  } catch {
    return null;
  }
}

/** When a Unix timestamp in seconds is, in the user's own time zone. */
export function formatTimestamp(seconds: number): string {
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime())
    ? `Unix time ${seconds}`
    : date.toLocaleString();
}
