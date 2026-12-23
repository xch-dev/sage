/**
 * The name a site gives itself, or null if it has none that can be seen. Characters that are
 * invisible or change the direction of text are left out, so that it can't disguise itself or the
 * text around it.
 */
export function siteName(metadata?: { name?: string }): string | null {
  const name = metadata?.name
    ?.replace(/[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}\u2800]/gu, '')
    .trim();

  return name || null;
}
