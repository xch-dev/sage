/** Tidies up a pasted key the way it's sent to the backend: lowercase words, one space apart,
 *  without punctuation or line breaks. */
export function cleanKey(key: string): string {
  return key
    .replace(/[^a-z0-9]/gi, ' ')
    .trim()
    .replace(/\s+/g, ' ')
    .toLowerCase();
}

export type RecognizedKey =
  | { type: 'seed_phrase'; words: 12 | 24 }
  | { type: 'private_key' }
  | { type: 'public_key' }
  | { type: 'address' }
  /** Several words, but not as many as a seed phrase has. */
  | { type: 'words'; count: number }
  | { type: 'unknown' };

/**
 * Tells what kind of key was pasted by its shape, by the same rules as the backend's `parse_key`.
 * Whether the words or the key are valid is only checked when it's imported. Gives `null` for an
 * empty field.
 */
export function recognizeKey(input: string): RecognizedKey | null {
  const key = cleanKey(input);
  if (!key) return null;

  const words = key.split(' ');

  if (words.length > 1) {
    return words.length === 12 || words.length === 24
      ? { type: 'seed_phrase', words: words.length }
      : { type: 'words', count: words.length };
  }

  const hex = key.replace(/^0x/, '');

  if (/^[0-9a-f]+$/.test(hex)) {
    if (hex.length === 64) return { type: 'private_key' };
    if (hex.length === 96) return { type: 'public_key' };
  }

  if (/^t?xch1[0-9a-z]+$/.test(key)) return { type: 'address' };

  return { type: 'unknown' };
}

/** Picks three different positions, in order, to check a written copy of a seed phrase against. */
export function pickWordsToCheck(wordCount: number): number[] {
  const positions = new Set<number>();

  while (positions.size < Math.min(3, wordCount)) {
    positions.add(Math.floor(Math.random() * wordCount));
  }

  return [...positions].sort((a, b) => a - b);
}
