import { z } from 'zod';
import * as wire from './commands';
import type { WalletConnectCommand } from './commands';
import {
  CONTACT_NAME_LIMIT,
  CONTACT_NOTE_LIMIT,
  CONTACTS_PAGE,
  NFTS_PAGE_SIZE,
  OFFERS_PAGE,
  OWNED_HANDLES_PAGE_SIZE,
  PUBLIC_KEYS_PAGE_SIZE,
  RESOLVE_LIMIT,
  RESOLVE_WINDOW_MS,
} from './limits';
import {
  MAX_PENDING_REQUESTS_PER_SESSION,
  TOO_MANY_PENDING_REQUESTS_ERROR,
  USER_REJECTED_ERROR,
  WRONG_WALLET_ERROR,
} from './sessions';

const assetFilter =
  'A null `type` always selects XCH and ignores `assetId`. For a CAT set `type` to `cat` and pass a 64-digit hex ID without `0x`. For `nft` or `did`, use a Bech32m ID (`nft1…` or `did:chia:1…`) or null for the entire category.';
const balances =
  'Both amounts are decimal strings in mojos. `confirmed` is the owned total, including pending outputs and coins locked in offers. `spendable` is the amount available to select.';
const queued =
  'Sage queues a signed transaction locally. The result can precede broadcast, peer acceptance and on-chain confirmation.';
const messageEncoding =
  'Sage decodes nonempty hex strings with or without a `0x` prefix and rejects an odd number of hex digits. For example, `"123456"` decodes to three bytes. Other messages use UTF-8. Sage signs the CLVM tree hash of the pair `("Chia Signed Message" . decoded_message)` and returns the signature in hex.';
const partialTerms =
  'When `partial.isVerified` is false, the requested asset comes from unverified memos and `requested[0].amount` is `"0"` as a placeholder. Treat the price as unknown.';
const lookupLimit = `Use 3–63 lowercase ASCII letters or digits, optionally prefixed with @. The two live handle lookups share a limit of ${RESOLVE_LIMIT} requests per ${RESOLVE_WINDOW_MS / 1000} seconds. On \`rate_limited\`, wait for the oldest request to leave that window before retrying.`;

// Keep the reference text out of the wallet bundle. Adding a method requires
// documenting it, but its parameters and result always come from the handler schemas.
const methods = {
  chip0002_chainId: [
    'Connection',
    'Get the active chain',
    'Returns the network ID, falling back to the network name.',
  ],
  chip0002_connect: [
    'Connection',
    'Check the connection',
    'Returns true for compatibility with CHIP-0002. Establish a WalletConnect session before calling this method.',
  ],
  chip0002_getPublicKeys: [
    'Connection',
    'List public keys',
    `Returns a page of derived public keys. Defaults to ${PUBLIC_KEYS_PAGE_SIZE} keys from offset zero, using unhardened derivation.`,
  ],
  chip0002_filterUnlockedCoins: [
    'Coins',
    'Filter coin IDs',
    'Pass coin IDs in `coinNames`. Sage excludes coins linked to transactions in its local mempool. The returned `coin_ids` can include coins reserved by normal offers. For selectable inputs use `chip0002_getAssetCoins` with `includedLocked` omitted or false.',
  ],
  chip0002_getAssetCoins: [
    'Coins',
    'List coins for an asset',
    assetFilter +
      ' The default page contains up to ten selectable coins. Set `includedLocked` to true to include locked coins. Building puzzles for externally tracked addresses can fail with a watch-only error.',
  ],
  chip0002_getAssetBalance: [
    'Coins',
    'Get an asset balance',
    assetFilter +
      ' ' +
      balances +
      ' A watch-only wallet reports no spendable coins.',
  ],
  chip0002_signCoinSpends: [
    'Signing',
    'Sign coin spends',
    'Returns an aggregated signature without submitting the spends. Set `partialSign` to true to allow a partial signature.',
  ],
  chip0002_signMessage: [
    'Signing',
    'Sign a message with a public key',
    'Returns the signature from the wallet key identified by `publicKey`. ' +
      messageEncoding,
  ],
  chip0002_sendTransaction: [
    'Signing',
    'Submit a signed spend bundle',
    'Submits a signed bundle to peers. Status 1 means a peer accepted it into its mempool, 2 means a peer is holding it pending, and 3 means rejection or an unknown outcome. If no peer responds, Sage returns 3 with a null error. No status proves on-chain confirmation.',
  ],
  chia_createOffer: [
    'Offers',
    'Create a signed offer',
    'Sage saves the offer and reserves the selected coins locally, which can tie up more than the offered amount. Anyone with the returned signed offer can take it. The result also includes the offer ID. Use `expiresAt` for a future Unix timestamp in seconds. Sage rejects `expiresAtSecond`.\n\nSet `preSplitFee` to a fixed number of mojos, including zero, to split coins before creating the offer. Sage rejects `preSplitFeePerCost`. Exact coins skip the split. A vault that reserves coins instead pays the fixed fee for the reservation even with exact coins. The reservation fee defaults to zero. Both splits and reservations pay their fee even if nobody takes the offer. When the result includes `preSplitTransactionId`, wait for that transaction to confirm before sharing the offer.\n\nNFT royalties can add to the XCH or CAT payment when the offer is taken. A request-only offer needs a positive network fee. For NFTs and options, use the Bech32m ID and an amount of 1 on either side.',
  ],
  chia_createPartialOffer: [
    'Offers',
    'Create a partially fillable offer',
    'Trades two different fungible assets (XCH or CATs) in positive whole mojos. `fee` pays for creation and `requiredFee` applies per fill. `minRequestAmount` must be between one mojo (the default) and the requested amount inclusive. The funding transaction locks the offered funds on chain. Wait for it to confirm before sharing the returned offer. Optional `expiresAt` uses Unix seconds. Expiry stops fills, but the maker must cancel to recover remaining funds. ' +
      queued,
  ],
  chia_importOffer: [
    'Offers',
    'Import an offer',
    'Restores an offer in the maker’s wallet and returns its ID. Importing a normal offer requires the wallet to know its inputs and reserves them locally. To restore a partial offer’s terms, first sync until the wallet discovers its coin. To accept another maker’s offer, use `chia_takeOffer`.',
  ],
  chia_takeOffer: [
    'Offers',
    'Take an offer',
    'Returns the transaction ID in `id`. For a partial offer, `amount` is the payment in mojos of the requested asset. Omit it to take the remainder. Each fill adds `requiredFee` to the network `fee`, which the user can edit during approval. For a normal offer, omit `amount` and take the whole offer. ' +
      queued,
  ],
  chia_cancelOffer: [
    'Offers',
    'Cancel an offer',
    'By default Sage requests an on-chain cancellation. Assume the offer can still be taken until the cancellation confirms. Setting `offChain` to true only removes the local record and leaves shared copies usable. A partial offer with unknown terms can be removed locally. Import its terms before cancelling on chain. A partial offer with known terms must be completed or cancelled before removal, even after expiry. For on-chain cancellation, Sage queues the signed transaction and can return before broadcast or peer acceptance.',
  ],
  chia_getAllOffers: [
    'Offers',
    'List saved offers',
    `Returns up to ${OFFERS_PAGE.default} offers by default, newest first, and a total before pagination. Filter by status or kind. The maximum page size is ${OFFERS_PAGE.max}. ` +
      partialTerms,
  ],
  chia_getOfferRecord: [
    'Offers',
    'Look up a saved offer',
    'Pass the 32-byte offer ID as 64 hex digits. A missing offer produces a `not_found` error. ' +
      partialTerms,
  ],
  chia_getNfts: [
    'NFTs',
    'List NFTs',
    `Returns NFTs ordered by name, including hidden NFTs. The default page size is ${NFTS_PAGE_SIZE}. Supply \`collectionId\` to limit results to one collection.`,
  ],
  chia_bulkMintNfts: [
    'NFTs',
    'Mint multiple NFTs',
    'Mints NFTs with the supplied DID and returns the NFT IDs. Each nonempty URI list needs its corresponding hash. ' +
      queued,
  ],
  chia_getWalletBalances: [
    'Tokens',
    'Get balances for multiple assets',
    'Pass an empty object to get XCH (even if zero) and visible CATs with a nonzero balance. In an explicit `assetIds` list, null selects XCH. Repeated IDs are combined and missing assets have zero balances. ' +
      balances +
      ' A watch-only wallet can report a positive selectable balance even though it cannot sign.',
  ],
  chia_send: [
    'Tokens',
    'Send XCH or a CAT',
    'Omit `assetId` for XCH or supply a CAT asset ID. Amount and fee are in mojos. Encode each entry in `memos` as even-length hex without a `0x` prefix. ' +
      queued,
  ],
  chia_updateCat: [
    'Tokens',
    'Update CAT details',
    'Suggest changes to a CAT already known to the wallet. Omitted fields are preserved. An icon URL must use HTTPS.',
  ],
  chia_getAddress: [
    'Connection',
    'Get the receive address',
    'Returns the current receive address for the connected wallet.',
  ],
  chia_signMessageByAddress: [
    'Signing',
    'Sign a message by address',
    'Returns the public key and signature for the supplied message and wallet address. ' +
      messageEncoding,
  ],
  chia_resolveHandle: [
    'XCHandles',
    'Resolve a handle',
    'Check the verification state before using the address. ' + lookupLimit,
  ],
  chia_getHandle: [
    'XCHandles',
    'Inspect a handle',
    'Returns the mapping, slot and pending transfer information. Check the verification and pending transfer states before use. ' +
      lookupLimit,
  ],
  chia_getOwnedHandles: [
    'XCHandles',
    'List owned handles',
    `Lists previously verified handles owned by the wallet without refreshing them. The default page size is ${OWNED_HANDLES_PAGE_SIZE}.`,
  ],
  chia_getContacts: [
    'Contacts',
    'Read a page of contacts',
    `Searches the address book. Each approval shares up to ${CONTACTS_PAGE.max} contacts, with a default of ${CONTACTS_PAGE.default}. Handle resolutions are cached.`,
  ],
  chia_addContact: [
    'Contacts',
    'Suggest a new contact',
    `Adds an address or handle after review. Prefix handle recipients with @ (for example, @alice). Names are limited to ${CONTACT_NAME_LIMIT} characters and notes to ${CONTACT_NOTE_LIMIT} after trimming. Existing contacts cannot be edited through this method.`,
  ],
} satisfies Record<
  WalletConnectCommand,
  [group: string, summary: string, description: string]
>;

// Viewers can otherwise suggest a maximum integer as the first page offset
// or fill mutually dependent fields with unrelated placeholder strings.
const xch = { assetId: '', amount: '1000000000000' };
const cat = { assetId: 'a'.repeat(64), amount: '1000' };
const requests: { [M in WalletConnectCommand]?: wire.Params<M> } = {
  chip0002_getAssetBalance: { type: null, assetId: null },
  chip0002_getAssetCoins: { type: null, assetId: null, limit: 10 },
  chia_createOffer: {
    offerAssets: [xch],
    requestAssets: [cat],
    preSplitFee: '1000',
  },
  chia_createPartialOffer: {
    offerAsset: xch,
    requestAsset: cat,
    minRequestAmount: '100',
  },
  chia_getAllOffers: {
    offset: 0,
    limit: 10,
    status: 'active',
    includeOfferData: false,
  },
  chia_getOfferRecord: { id: 'a'.repeat(64), includeOfferData: false },
  chia_getContacts: { offset: 0, limit: 10 },
  chia_getWalletBalances: { assetIds: [null] },
};

const results: { [M in WalletConnectCommand]?: wire.Return<M> } = {
  chip0002_sendTransaction: { status: 1, error: null },
  chip0002_getAssetBalance: {
    confirmed: '900',
    spendable: '0',
    spendableCoinCount: 0,
  },
};

const approvalNotes = {
  required: 'Sage asks the user to approve each request.',
  includeOfferData:
    'Sage asks for approval only when `includeOfferData` is true. Signed offers can be taken by anyone who has them.',
  none: 'Sage does not prompt for this method after session approval.',
};

function registry() {
  return z.registry<{ id: string; description?: string }>();
}

function componentUri(id: string) {
  return '#/components/schemas/' + id;
}

function content(
  schemas: ReturnType<typeof registry>,
  schema: z.ZodType,
  name: string,
  example?: unknown,
) {
  const id = schemas.get(schema)?.id ?? name;
  if (!schemas.has(schema)) schemas.add(schema, { id });
  return {
    'application/json': { schema: { $ref: componentUri(id) }, example },
  };
}

function components(
  metadata: ReturnType<typeof registry>,
  io: 'input' | 'output',
) {
  const { schemas } = z.toJSONSchema(metadata, {
    io,
    metadata,
    uri: componentUri,
  });
  // These schemas live inside one OpenAPI document. Keep references relative
  // to that document instead of giving each component its own schema resource.
  for (const schema of Object.values(schemas)) {
    delete schema.$schema;
    delete schema.$id;
  }
  return schemas;
}

export function walletConnectOpenApi(version: string) {
  // Inputs accept unknown keys that Zod strips. Results describe just the
  // fields returned to the site, so keep the two conversions separate.
  const inputs = registry()
    .add(wire.coinType, {
      id: 'CoinInput',
      description: 'A parent coin ID, puzzle hash and amount in mojos.',
    })
    .add(wire.coinSpendType, {
      id: 'CoinSpend',
      description: 'The input coin, revealed puzzle and solution to spend it.',
    })
    .add(wire.spendBundleType, {
      id: 'SpendBundle',
      description: 'Coin spends and their aggregated signature.',
    })
    .add(wire.assetAmount, {
      id: 'AssetAmount',
      description:
        'Use an empty `assetId` for XCH and a 64-digit hex ID for a CAT. Amounts are in mojos. A CAT can include a hidden puzzle hash. Normal offers also accept NFT (`nft1…`) and option (`option1…`) IDs with amount 1.',
    })
    .add(wire.nftMint, {
      id: 'NftMint',
      description:
        'Recipient, content, edition and royalty settings for a single mint. Royalty rates are in ten-thousandths.',
    });
  const outputs = registry()
    .add(wire.coinType, {
      id: 'Coin',
      description: 'A coin returned by an asset query. Amounts are in mojos.',
    })
    .add(wire.nft, {
      id: 'Nft',
      description:
        'An NFT with its current coin, collection, content links and royalty information.',
    })
    .add(wire.offerRecord, {
      id: 'Offer',
      description:
        'An offer from the maker’s perspective. For a verified partial offer, `offered` and `requested` show the original totals. Use `partial.remainingOfferedAmount` and `partial.remainingRequestedAmount` for the amounts left. The signed offer string is optional and requires approval to share. ' +
        partialTerms,
    })
    .add(wire.offerAssetRecord, {
      id: 'OfferAsset',
      description:
        'A null `assetId` means XCH. `royalty` is an additional amount, and `royaltyBasisPoints` gives an NFT’s rate. In a saved normal offer, requested NFTs and options use `"0"` as a placeholder amount. Supply 1 when creating an offer.',
    })
    .add(wire.partialOfferRecord, {
      id: 'PartialOffer',
      description:
        'A partial offer’s remaining funds, terms and fills. When terms are unknown, fields such as `remainingRequestedAmount` and `priceNumerator` here are null.',
    })
    .add(wire.handleRecord, {
      id: 'Handle',
      description:
        'A `status` of `changed` flags an unacknowledged change to the resolved address. Check `verification` before relying on the mapping. `cached` means Sage read a stored mapping. Handle lookups always return `previousAddress`, `lastSentAddress` and `changedFrom` as null. Approved contact results may include that history.',
    })
    .add(wire.handleSlot, {
      id: 'HandleSlot',
      description: 'The on-chain registry slot for an XCHandle.',
    })
    .add(wire.pendingTransfer, {
      id: 'PendingTransfer',
      description:
        'A proposed handle transfer and its earliest execution height.',
    })
    .add(wire.contactRecord, {
      id: 'Contact',
      description:
        'An address book entry identified by its recipient. A handle’s cached resolution can be out of date.',
    });

  const names = Object.keys(
    wire.walletConnectCommands,
  ) as WalletConnectCommand[];
  const paths = Object.fromEntries(
    names.map((method) => {
      const command = wire.walletConnectCommands[method];
      const [group, summary, description] = methods[method];
      const approval = command.confirm
        ? 'required'
        : wire.requiresApproval(method, { includeOfferData: true })
          ? 'includeOfferData'
          : 'none';

      return [
        '/' + method,
        {
          post: {
            operationId: method,
            tags: [group],
            summary,
            description: description + '\n\n' + approvalNotes[approval],
            'x-sage-approval': approval,
            requestBody: {
              required: !command.paramsType.safeParse(undefined).success,
              content: content(
                inputs,
                command.paramsType,
                method + 'Params',
                requests[method],
              ),
            },
            responses: {
              '200': {
                description: 'WalletConnect result',
                content: content(
                  outputs,
                  command.returnType,
                  method + 'Result',
                  results[method],
                ),
              },
            },
          },
        },
      ];
    }),
  );

  return {
    openapi: '3.1.0',
    info: {
      title: 'Sage WalletConnect',
      version,
      description: [
        'Use the operation ID as the WalletConnect method in an approved Chia session. The POST paths are for documentation only. Send the request body as `params` and read the success response as `result`.',
        'Individual transaction amounts and fees must be unsigned 64-bit integers in mojos. Aggregate balances can be larger. Use decimal strings outside JavaScript’s safe integer range. The backend requires unsigned 32-bit integers for `offset` and `limit`, even where the request schema accepts larger values. Some methods impose a smaller page size.',
        'Signing requires a wallet with signing keys. Builds without XCHandles disable handle lookups and support only address contacts.',
        `A session can have ${MAX_PENDING_REQUESTS_PER_SESSION} requests waiting for approval. On \`too_many_pending_requests\` (${TOO_MANY_PENDING_REQUESTS_ERROR.code}), wait for one to finish. On \`wrong_wallet\` (${WRONG_WALLET_ERROR.code}), switch back to the session’s wallet and network.`,
        `Code ${USER_REJECTED_ERROR.code} can mean rejection or a request error such as` +
          ' `not_found` or `rate_limited`. If present, parse `error.data` as JSON. It can contain a specific `code` (for example, `{"code":"not_found"}`) or a list of affected `recipients`.',
      ].join('\n\n'),
    },
    paths,
    components: {
      schemas: {
        ...components(inputs, 'input'),
        ...components(outputs, 'output'),
      },
    },
  };
}
