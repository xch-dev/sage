import { z } from 'zod';
import {
  CONTACT_NAME_LIMIT,
  CONTACT_NOTE_LIMIT,
  CONTACTS_PAGE,
  OFFERS_PAGE,
} from './limits';

const safeAmount = z.number().or(z.string());

// Only whole mojos can be paid. Bound suggested fees before expanding them
// into localized decimal amounts in an approval.
const fixedFee = z
  .number()
  .int()
  .nonnegative()
  .or(
    z
      .string()
      .regex(/^[0-9]{1,20}$/)
      .refine((value) => value.length < 20 || value <= '18446744073709551615'),
  );

const coinType = z.object({
  parent_coin_info: z.string(),
  puzzle_hash: z.string(),
  amount: safeAmount,
});

const coinSpendType = z.object({
  coin: coinType,
  puzzle_reveal: z.string(),
  solution: z.string(),
});

const spendBundleType = z.object({
  coin_spends: z.array(coinSpendType),
  aggregated_signature: z.string(),
});

const assetAmount = z.object({
  assetId: z.string(),
  hiddenPuzzleHash: z.string().optional(),
  amount: safeAmount,
});

// The latest expiry an offer can have: the last second of the year 9999.
const MAX_EXPIRES_AT = 253_402_300_799;

// When an offer stops being takeable, in seconds since the Unix epoch. This
// doesn't depend on the clock, since a request can expire while it waits to be
// approved: the handlers check that it hasn't expired once it's approved.
const expiresAt = z
  .number()
  .int()
  .positive()
  .max(MAX_EXPIRES_AT, { error: 'expiresAt is after the year 9999' });

// #1045 proposed `expiresAtSecond`. A site that sends it would otherwise get
// an offer that never expires, since unknown keys are dropped.
const misspelledExpiresAt = z
  .never({ error: 'Use expiresAt, not expiresAtSecond' })
  .optional();

const nft = z.object({
  launcherId: z.string(),
  collectionId: z.string().nullable(),
  collectionName: z.string().nullable(),
  minterDid: z.string().nullable(),
  ownerDid: z.string().nullable(),
  name: z.string().nullable(),
  createdHeight: z.number().nullable(),
  coinId: z.string(),
  address: z.string(),
  royaltyAddress: z.string(),
  royaltyTenThousandths: z.number(),
  dataUris: z.array(z.string()),
  dataHash: z.string().nullable(),
  metadataUris: z.array(z.string()),
  metadataHash: z.string().nullable(),
  licenseUris: z.array(z.string()),
  licenseHash: z.string().nullable(),
  editionNumber: z.number().nullable(),
  editionTotal: z.number().nullable(),
});

const nftMint = z.object({
  address: z.string().optional(),
  royaltyAddress: z.string().optional(),
  royaltyTenThousandths: z.number().optional(),
  dataUris: z.array(z.string()).optional(),
  dataHash: z.string().optional(),
  metadataUris: z.array(z.string()).optional(),
  metadataHash: z.string().optional(),
  licenseUris: z.array(z.string()).optional(),
  licenseHash: z.string().optional(),
  editionNumber: z.number().optional(),
  editionTotal: z.number().optional(),
});

const handleRecord = z.object({
  handle: z.string(),
  handleHash: z.string(),
  address: z.string(),
  status: z.enum(['verified', 'changed']),
  previousAddress: z.string().nullable(),
  lastSentAddress: z.string().nullable(),
  changedFrom: z.string().nullable(),
  cached: z.boolean(),
  verification: z.enum([
    'verified',
    'outdated',
    'unverified',
    'stale',
    'expired',
  ]),
  verificationReason: z.string().nullable(),
  ownerLauncherId: z.string(),
  resolvedLauncherId: z.string(),
  expiration: z.number(),
  slotCoinId: z.string(),
  slotConfirmationHeight: z.number(),
  resolvedCoinId: z.string(),
  resolvedConfirmationHeight: z.number(),
  updatedHeight: z.number(),
  verifiedHeight: z.number(),
  verifiedTimestamp: z.number(),
  lastVerifiedAt: z.number(),
});

// Contacts are identified by their recipient. Their row IDs aren't shared: sites
// can't change contacts, so they've no use for them, and they'd hint at how many
// contacts were ever made.
const contactRecord = z.object({
  name: z.string(),
  note: z.string().nullable(),
  kind: z.enum(['address', 'handle']),
  recipient: z.string(),
  handle: z.string().nullable(),
  address: z.string().nullable(),
  resolution: handleRecord.nullable(),
  createdAt: z.number(),
  updatedAt: z.number(),
});

const handleSlot = z.object({
  registryLauncherId: z.string(),
  counter: z.number(),
  leftHandleHash: z.string(),
  rightHandleHash: z.string(),
  parentId: z.string(),
  parentParentId: z.string(),
  parentInnerPuzzleHash: z.string(),
  indexedHeight: z.number(),
});

const pendingTransfer = z.object({
  newOwnerLauncherId: z.string(),
  newResolvedLauncherId: z.string(),
  minimumExecutionHeight: z.number(),
  initiatorCoinId: z.string(),
  executorCoinId: z.string(),
  updateConfirmationHeight: z.number(),
  updateSlotCoinId: z.string().nullable(),
});

// An asset on one side of an offer. XCH has a null assetId, a CAT its asset id
// in hex, and an NFT, DID or option its bech32m id (nft1..., did:chia:1...,
// option1...).
const offerAssetRecord = z.object({
  assetId: z.string().nullable(),
  kind: z.enum(['token', 'nft', 'did', 'option']),
  name: z.string().nullable(),
  ticker: z.string().nullable(),
  precision: z.number(),
  amount: z.string(),
  // The royalty paid on top of this amount to the creators of the NFTs it is
  // traded for. Always 0 for an NFT itself.
  royalty: z.string(),
  // An NFT's royalty rate, in basis points (500 is 5%). Null for other assets.
  royaltyBasisPoints: z.number().nullable(),
  // Set for a CAT with a revocation layer.
  revocationAddress: z.string().nullable(),
});

const offerStatus = z.enum([
  'pending',
  'active',
  'completed',
  'cancelled',
  'expired',
]);

const offerKind = z.enum(['normal', 'partial']);

// The terms and progress of a CHIP-0052 partial offer. Amounts are in mojos.
// An offer found on chain is unverified until it's imported or first filled,
// and the amounts that depend on its terms are null until then.
const partialOfferRecord = z.object({
  // The coin that holds what's left, unless it was used up or clawed back.
  coinId: z.string().nullable(),
  isVerified: z.boolean(),
  totalOfferedAmount: z.string(),
  remainingOfferedAmount: z.string(),
  filledOfferedAmount: z.string(),
  filledRequestedAmount: z.string(),
  remainingRequestedAmount: z.string().nullable(),
  minRequestedAmount: z.string().nullable(),
  requiredFee: z.string().nullable(),
  // A fill that pays r of the requested asset takes
  // floor(r * priceNumerator / priceDenominator) of the offered asset.
  priceNumerator: z.string().nullable(),
  priceDenominator: z.string().nullable(),
  // Oldest first. Only tracked for the wallet's own offers.
  fills: z.array(
    z.object({
      coinId: z.string(),
      requestedAmount: z.string(),
      offeredAmount: z.string(),
      height: z.number(),
      timestamp: z.number().nullable(),
    }),
  ),
});

// An offer in the wallet: one it made, or one the user imported. `offered` is
// what the maker gives and `requested` what the maker receives; for a partial
// offer, that's the whole offer as it was made.
const offerRecord = z.object({
  id: z.string(),
  kind: offerKind,
  status: offerStatus,
  creationTimestamp: z.number(),
  expirationHeight: z.number().nullable(),
  expirationTimestamp: z.number().nullable(),
  fee: z.string(),
  offered: z.array(offerAssetRecord),
  requested: z.array(offerAssetRecord),
  // Set for a partial offer.
  partial: partialOfferRecord.nullable(),
  // The signed offer string, only when the site asked for it with
  // includeOfferData and the user approved sharing it. A partial offer's
  // describes the coin that holds what's left, so it changes with every fill,
  // and it's left out while the offer's terms aren't known.
  offer: z.string().optional(),
});

enum MempoolInclusionStatus {
  SUCCESS = 1, // Transaction added to mempool
  PENDING = 2, // Transaction not yet added to mempool
  FAILED = 3, // Transaction was invalid and dropped
}

// Convert the array into an object keyed by the `command`
export const walletConnectCommands = {
  chip0002_chainId: {
    paramsType: z.object({}).optional(),
    returnType: z.string(),
    confirm: false,
  },
  chip0002_connect: {
    paramsType: z
      .object({
        eager: z.boolean().optional(),
      })
      .optional(),
    returnType: z.boolean(),
    confirm: false,
  },
  chip0002_getPublicKeys: {
    paramsType: z
      .object({
        limit: z.number().optional(),
        offset: z.number().optional(),
        hardened: z.boolean().optional(),
      })
      .optional(),
    returnType: z.array(z.string()),
    confirm: false,
  },
  chip0002_filterUnlockedCoins: {
    paramsType: z.object({ coinNames: z.array(z.string()).min(1) }),
    returnType: z.object({ coin_ids: z.array(z.string()) }),
    confirm: false,
  },
  chip0002_getAssetCoins: {
    paramsType: z.object({
      type: z.enum(['cat', 'nft', 'did']).nullable(),
      assetId: z.string().nullable(),
      includedLocked: z.boolean().optional(),
      offset: z.number().optional(),
      limit: z.number().optional(),
    }),
    returnType: z.array(
      z.object({
        coin: coinType,
        coinName: z.string(),
        puzzle: z.string(),
        confirmedBlockIndex: z.number(),
        locked: z.boolean(),
        lineageProof: z
          .object({
            parentName: z.string().nullable(),
            innerPuzzleHash: z.string().nullable(),
            amount: safeAmount.nullable(),
          })
          .nullable(),
      }),
    ),
    confirm: false,
  },
  chip0002_getAssetBalance: {
    paramsType: z.object({
      type: z.enum(['cat', 'nft', 'did']).nullable(),
      assetId: z.string().nullable(),
    }),
    returnType: z.object({
      confirmed: z.string(),
      spendable: z.string(),
      spendableCoinCount: z.number(),
    }),
    confirm: false,
  },
  chip0002_signCoinSpends: {
    paramsType: z.object({
      coinSpends: z.array(coinSpendType),
      partialSign: z.boolean().optional(),
    }),
    returnType: z.string(),
    confirm: true,
  },
  chip0002_signMessage: {
    paramsType: z.object({
      message: z.string(),
      publicKey: z.string(),
    }),
    returnType: z.string(),
    confirm: true,
  },
  chip0002_sendTransaction: {
    paramsType: z.object({ spendBundle: spendBundleType }),
    returnType: z.object({
      status: z
        .number()
        .refine((val) => Object.values(MempoolInclusionStatus).includes(val)),
      error: z.string().nullable(),
    }),
    confirm: false,
  },
  chia_takeOffer: {
    paramsType: z.object({
      offer: z.string(),
      fee: fixedFee.optional(),
      // How much of a partial offer's requested asset to pay, in mojos.
      // Leave it out to take everything that's left. A normal offer is
      // always taken whole, so this is an error for one.
      amount: safeAmount.optional(),
    }),
    returnType: z.object({
      id: z.string(),
    }),
    confirm: true,
  },
  // Makes a CHIP-0052 partial offer, which trades one fungible asset for
  // another and can be taken a part at a time. Unlike `chia_createOffer`, this
  // submits a transaction that locks the offered amount on chain, and `fee`
  // pays for that transaction.
  chia_createPartialOffer: {
    paramsType: z.object({
      offerAsset: assetAmount,
      requestAsset: assetAmount,
      // The least of the requested asset that each fill must pay, in mojos.
      minRequestAmount: safeAmount.optional(),
      // The network fee that each fill must pay, in mojos.
      requiredFee: safeAmount.optional(),
      // When the offer stops being fillable.
      expiresAt: expiresAt.optional(),
      expiresAtSecond: misspelledExpiresAt,
      fee: fixedFee.optional(),
    }),
    returnType: z.object({
      id: z.string(),
      offer: z.string(),
      transactionId: z.string(),
    }),
    confirm: true,
  },
  // Saves an offer in the wallet. For a partial offer the wallet made, which
  // it found on chain without its terms, this is what makes the terms known.
  chia_importOffer: {
    paramsType: z.object({
      offer: z.string(),
    }),
    returnType: z.object({
      id: z.string(),
    }),
    confirm: true,
  },
  chia_createOffer: {
    paramsType: z.object({
      offerAssets: z.array(assetAmount),
      requestAssets: z.array(assetAmount),
      fee: fixedFee.optional(),
      // When the offer stops being takeable. Leave it out for an offer that
      // never expires.
      expiresAt: expiresAt.optional(),
      expiresAtSecond: misspelledExpiresAt,
      // First split the coins the offer would spend into the exact amounts it
      // offers, in a transaction paying this fee, so the offer spends one coin
      // per asset and the rest of the balance isn't locked up by it. The offer
      // is pending until that transaction confirms, so it shouldn't be shared
      // before then. If the coins are already the exact amounts, nothing is
      // split.
      preSplitFee: fixedFee.optional(),
      // Reject rates explicitly instead of silently dropping the field.
      preSplitFeePerCost: z
        .never({ error: 'Use a fixed split fee in preSplitFee' })
        .optional(),
    }),
    returnType: z.object({
      id: z.string(),
      offer: z.string(),
      // Set when the coins had to be split: the offer is pending until this
      // transaction confirms.
      preSplitTransactionId: z.string().optional(),
    }),
    confirm: true,
  },
  chia_cancelOffer: {
    paramsType: z.object({
      id: z.string(),
      fee: fixedFee.optional(),
      // Only removes the offer from the wallet, without spending its coins.
      // Anyone who already has the offer file can still take it. A partial
      // offer holds its funds on chain, so this is an error for one that's
      // still open.
      offChain: z.boolean().optional(),
    }),
    returnType: z.object({}),
    confirm: true,
  },
  // The wallet's offers, newest first unless sorted otherwise. Read-only, so it
  // doesn't ask the user, like the reference wallet's method of the same name,
  // unless the site asks for the signed offers (see requiresApproval).
  chia_getAllOffers: {
    paramsType: z
      .object({
        offset: z.number().int().min(0).optional(),
        // Each record is read with its assets, so a call returns at most a page.
        limit: z.number().int().min(1).max(OFFERS_PAGE.max).optional(),
        status: offerStatus.optional(),
        kind: offerKind.optional(),
        sortMode: z.enum(['created', 'expiration']).optional(),
        ascending: z.boolean().optional(),
        // Include the signed offer strings. The user is asked first, since
        // anyone with one can take the offer.
        includeOfferData: z.boolean().optional(),
      })
      .optional(),
    returnType: z.object({
      offers: z.array(offerRecord),
      // How many offers match the status and kind filters, before paging.
      total: z.number(),
    }),
    confirm: false,
  },
  chia_getOfferRecord: {
    paramsType: z.object({
      id: z
        .string()
        .regex(/^[0-9a-fA-F]{64}$/, 'id must be a 32-byte hex offer id'),
      // As for chia_getAllOffers.
      includeOfferData: z.boolean().optional(),
    }),
    returnType: offerRecord,
    confirm: false,
  },
  chia_getNfts: {
    paramsType: z.object({
      limit: z.number().optional(),
      offset: z.number().optional(),
      collectionId: z.string().optional(),
    }),
    returnType: z.object({
      nfts: z.array(nft),
    }),
    confirm: false,
  },
  chia_getWalletBalances: {
    paramsType: z.object({
      // The tokens to report, with null for XCH. A token the wallet doesn't
      // hold is reported with zero balances. Leave it out (or send null) to
      // get XCH and every visible CAT the wallet holds. Asset IDs come back in
      // lower case without 0x.
      assetIds: z.array(z.string().nullable()).max(100).nullish(),
    }),
    returnType: z.object({
      balances: z.array(
        z.object({
          assetId: z.string().nullable(),
          confirmed: z.string(),
          spendable: z.string(),
        }),
      ),
    }),
    confirm: false,
  },
  chia_send: {
    paramsType: z.object({
      assetId: z.string().optional(),
      amount: safeAmount,
      fee: fixedFee.optional(),
      address: z.string(),
      memos: z.array(z.string()).optional(),
    }),
    returnType: z.object({}),
    confirm: true,
  },
  chia_bulkMintNfts: {
    paramsType: z.object({
      did: z.string(),
      nfts: z.array(nftMint),
      fee: safeAmount.optional(),
    }),
    returnType: z.object({
      nftIds: z.array(z.string()),
    }),
    confirm: true,
  },
  chia_getAddress: {
    paramsType: z.object({}),
    returnType: z.object({
      address: z.string(),
    }),
    confirm: false,
  },
  chia_signMessageByAddress: {
    paramsType: z.object({
      message: z.string(),
      address: z.string(),
    }),
    returnType: z.object({
      publicKey: z.string(),
      signature: z.string(),
    }),
    confirm: true,
  },
  // XCHandles reads. Every handle is verified against the blockchain, and the
  // result carries its verification state and any change warning, so that a site
  // never has to trust a bare address. XCHandles failures set the JSON-RPC
  // error's data to JSON with a `code`, which is a HandleErrorCode such as
  // 'expired' or 'unavailable', or 'rate_limited' when sites resolve too many
  // handles in a short time.
  //
  // There's no reverse lookup for sites: which handles have been looked up for
  // other addresses, in this wallet or another on the network, is private. For
  // the same reason, handle records sent to sites without asking the user say
  // whether a handle changed hands, but leave out the addresses it was used
  // with before (previousAddress, lastSentAddress and changedFrom are null).
  chia_resolveHandle: {
    paramsType: z.object({ handle: z.string() }),
    returnType: handleRecord,
    confirm: false,
  },
  chia_getHandle: {
    paramsType: z.object({ handle: z.string() }),
    returnType: z.object({
      handle: handleRecord,
      slot: handleSlot,
      pendingTransferStatus: z.enum([
        'none',
        'verified',
        'unverified',
        'unavailable',
      ]),
      pendingTransfer: pendingTransfer.nullable(),
    }),
    confirm: false,
  },
  // Verified handles whose owner NFT or DID is in this wallet. Other handles
  // Sage knows about aren't shared with sites.
  chia_getOwnedHandles: {
    paramsType: z
      .object({
        limit: z.number().optional(),
        offset: z.number().optional(),
      })
      .optional(),
    returnType: z.object({
      handles: z.array(handleRecord),
      total: z.number(),
    }),
    confirm: false,
  },
  // The address book. Contacts are personal, so the user approves every read,
  // and there is no reverse lookup for sites. A site can suggest a contact, which
  // the user reviews before it's saved, but can't change or delete contacts.
  // Handle contacts carry the mapping Sage last verified, with its verification
  // state and any change warning; it's read from the local store, so resolve
  // the handle before relying on its address.
  chia_getContacts: {
    paramsType: z
      .object({
        search: z.string().optional(),
        // One approval shares at most a page of contacts.
        limit: z.number().int().min(1).max(CONTACTS_PAGE.max).optional(),
        offset: z.number().int().min(0).optional(),
      })
      .optional(),
    returnType: z.object({
      contacts: z.array(contactRecord),
      total: z.number(),
    }),
    confirm: true,
  },
  chia_addContact: {
    paramsType: z.object({
      // Lengths are in characters, as the backend counts them, not UTF-16
      // code units.
      name: z
        .string()
        .trim()
        .min(1)
        .refine(
          (name) => [...name].length <= CONTACT_NAME_LIMIT,
          'name is too long',
        ),
      recipient: z.string().trim().min(1),
      note: z
        .string()
        .trim()
        .refine(
          (note) => [...note].length <= CONTACT_NOTE_LIMIT,
          'note is too long',
        )
        .optional(),
    }),
    returnType: contactRecord,
    confirm: true,
  },
  // Update the display name, ticker, icon and description of a CAT this wallet
  // already holds (the same record update_cat edits). Nothing is signed; the user
  // reviews the suggestion against the asset id and approves or rejects it.
  chia_updateCat: {
    paramsType: z.object({
      assetId: z
        .string()
        .regex(
          /^(0x)?[0-9a-fA-F]{64}$/,
          'assetId must be a 32-byte hex asset id',
        ),
      name: z.string().trim().min(1).max(64).optional(),
      ticker: z.string().trim().min(1).max(16).optional(),
      iconUrl: z
        .string()
        .url()
        .max(512)
        .refine((url) => url.startsWith('https://'), 'iconUrl must be https')
        .optional(),
      description: z.string().trim().max(280).optional(),
    }),
    returnType: z.object({}),
    confirm: true,
  },
} as const;

// Define a union of valid commands
export type WalletConnectCommand = keyof typeof walletConnectCommands;

// The documentation generator names these shared schemas without registering
// global Zod metadata in the wallet.
export {
  assetAmount,
  coinSpendType,
  coinType,
  contactRecord,
  handleRecord,
  handleSlot,
  nft,
  nftMint,
  offerAssetRecord,
  offerRecord,
  partialOfferRecord,
  pendingTransfer,
  spendBundleType,
};

type Config<C extends WalletConnectCommand> = (typeof walletConnectCommands)[C];

export type Params<C extends WalletConnectCommand> = z.infer<
  Config<C>['paramsType']
>;

export type Return<C extends WalletConnectCommand> = z.infer<
  Config<C>['returnType']
>;

// Function to parse params based on the command
export const parseCommand = <C extends WalletConnectCommand>(
  command: C,
  params: unknown,
): z.infer<Config<C>['paramsType']> => {
  const commandInfo = walletConnectCommands[command];
  return commandInfo.paramsType.parse(params) as Params<C>;
};

// Lookups that only need approval when the site asks for the signed offers.
const OFFER_DATA_COMMANDS = new Set<WalletConnectCommand>([
  'chia_getAllOffers',
  'chia_getOfferRecord',
]);

/**
 * Whether the user has to approve a request before it runs. A signed offer can
 * be taken by anyone who has it, so a site gets one only with the user's
 * approval, while the rest of an offer's details are shared without asking.
 */
export function requiresApproval(
  command: WalletConnectCommand,
  params: unknown,
): boolean {
  if (walletConnectCommands[command].confirm) return true;

  return (
    OFFER_DATA_COMMANDS.has(command) &&
    typeof params === 'object' &&
    params !== null &&
    'includeOfferData' in params &&
    params.includeOfferData === true
  );
}
