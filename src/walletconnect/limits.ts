// Runtime limits that Zod's JSON Schema conversion cannot infer.
export const CONTACT_NAME_LIMIT = 64;
export const CONTACT_NOTE_LIMIT = 1000;
export const RESOLVE_LIMIT = 20;
export const RESOLVE_WINDOW_MS = 60_000;

export const OFFERS_PAGE = { default: 50, max: 100 } as const;
export const CONTACTS_PAGE = { default: 50, max: 100 } as const;
export const OWNED_HANDLES_PAGE_SIZE = 50;
export const PUBLIC_KEYS_PAGE_SIZE = 10;
export const NFTS_PAGE_SIZE = 10;
