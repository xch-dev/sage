import { describe, expect, it } from 'vitest';
import { z } from 'zod';
import committed from '../../docs/generated/walletconnect-openapi.json';
import { version } from '../../src-tauri/tauri.conf.json';
import {
  requiresApproval,
  walletConnectCommands,
  type WalletConnectCommand,
} from './commands';
import { requestError } from './errors';
import { walletConnectOpenApi } from './openapi';
import { USER_REJECTED_ERROR } from './sessions';

const spec = walletConnectOpenApi(version);
const { schemas } = spec.components;
const names = Object.keys(walletConnectCommands) as WalletConnectCommand[];

// Expand local references to compare each operation with a direct conversion
// of its wire schema, independent of how the generator shares components.
function expand(schema: unknown) {
  return JSON.parse(
    JSON.stringify(schema, (key, value) => {
      if (
        key === '$schema' ||
        (key === 'description' && typeof value === 'string')
      )
        return undefined;
      if (value?.$ref) {
        const name = value.$ref.replace(/^#\/components\/schemas\//, '');
        expect(schemas[name], value.$ref).toBeDefined();
        return schemas[name];
      }
      return value;
    }),
  );
}

describe('WalletConnect OpenAPI', () => {
  it('matches the committed reference', () => {
    expect(
      spec,
      'Run pnpm generate:walletconnect-openapi and commit the result',
    ).toEqual(committed);
  });

  it('publishes one documented operation per method at the release version', () => {
    expect(spec.openapi).toBe('3.1.0');
    expect(spec.info.version).toBe(version);
    expect(Object.keys(spec.paths).sort()).toEqual(
      names.map((name) => '/' + name).sort(),
    );
  });

  it.each(names)('describes the params, result and approval for %s', (name) => {
    const { paramsType, returnType } = walletConnectCommands[name];
    const { post } = spec.paths['/' + name];
    expect(post.operationId).toBe(name);
    expect(post.summary).toBeTruthy();
    expect(post.description).toMatch(/.+\n\nSage /);
    expect(post.requestBody.required).toBe(
      !paramsType.safeParse(undefined).success,
    );
    const { example, schema } = post.requestBody.content['application/json'];
    if (example !== undefined)
      expect(paramsType.parse(example)).toEqual(example);
    expect(expand(schema)).toEqual(
      expand(z.toJSONSchema(paramsType, { io: 'input' })),
    );
    const response = post.responses['200'].content['application/json'];
    if (response.example !== undefined)
      expect(returnType.parse(response.example)).toEqual(response.example);
    expect(expand(response.schema)).toEqual(
      expand(z.toJSONSchema(returnType, { io: 'output' })),
    );
    const approval = post['x-sage-approval'];
    expect(approval === 'required').toBe(requiresApproval(name, {}));
    expect(approval !== 'none').toBe(
      requiresApproval(name, { includeOfferData: true }),
    );
  });

  it('supplies valid examples where viewers invent forbidden fields or statuses', () => {
    for (const name of ['chia_createOffer', 'chia_createPartialOffer']) {
      const { example } =
        spec.paths['/' + name].post.requestBody.content['application/json'];
      expect(example).toBeDefined();
      expect(example).not.toHaveProperty('expiresAtSecond');
    }
    const { post } = spec.paths['/chip0002_sendTransaction'];
    expect(
      post.responses['200'].content['application/json'].example,
    ).toBeDefined();
  });

  it('documents a fixed split fee and when to wait for confirmation', () => {
    const { post } = spec.paths['/chia_createOffer'];
    const { example } = post.requestBody.content['application/json'];
    expect(example).toHaveProperty('preSplitFee', '1000');
    expect(example).not.toHaveProperty('preSplitFeePerCost');
    expect(post.description).toMatch(/rejects `preSplitFeePerCost`/);
    expect(post.description).toMatch(/reservation even with exact coins/);
    expect(post.description).toMatch(/preSplitTransactionId.*confirm/);
  });

  it('uses a partial offer example with a fillable minimum', () => {
    const { example } =
      spec.paths['/chia_createPartialOffer'].post.requestBody.content[
        'application/json'
      ];
    const { offerAsset, requestAsset, minRequestAmount } =
      walletConnectCommands.chia_createPartialOffer.paramsType.parse(example);
    expect(offerAsset.assetId).not.toBe(requestAsset.assetId);
    for (const amount of [
      offerAsset.amount,
      requestAsset.amount,
      minRequestAmount,
    ]) {
      expect(String(amount)).toMatch(/^[1-9][0-9]*$/);
    }
    expect(BigInt(minRequestAmount ?? 0)).toBeLessThanOrEqual(
      BigInt(requestAsset.amount),
    );
  });

  it('distinguishes queued transactions from peer acceptance', () => {
    for (const name of [
      'chia_send',
      'chia_createPartialOffer',
      'chia_takeOffer',
      'chia_cancelOffer',
      'chia_bulkMintNfts',
    ]) {
      expect(spec.paths['/' + name].post.description).toMatch(
        /queue.*broadcast/,
      );
    }
    expect(spec.paths['/chia_cancelOffer'].post.description).toMatch(
      /taken.*cancellation confirms/,
    );
  });

  it('explains the effect of asset filters and the limits of peer acknowledgements', () => {
    for (const name of ['chip0002_getAssetBalance', 'chip0002_getAssetCoins']) {
      expect(spec.paths['/' + name].post.description).toMatch(
        /null.*XCH.*cat.*64/,
      );
    }
    for (const name of ['chip0002_getAssetBalance', 'chia_getWalletBalances']) {
      expect(spec.paths['/' + name].post.description).toMatch(
        /confirmed.*pending.*spendable/,
      );
    }
    const { description } = spec.paths['/chip0002_sendTransaction'].post;
    expect(description).toMatch(/1.*mempool.*2.*pending.*3.*unknown/);
  });

  it('documents runtime restrictions that JSON Schema cannot infer', () => {
    for (const name of ['chip0002_signMessage', 'chia_signMessageByAddress']) {
      expect(spec.paths['/' + name].post.description).toMatch(
        /hex.*0x.*odd.*UTF-8.*Chia Signed Message/,
      );
    }
    expect(spec.paths['/chia_send'].post.description).toMatch(/memos.*hex/);
    expect(spec.paths['/chia_updateCat'].post.description).toContain('HTTPS');
    expect(spec.paths['/chia_addContact'].post.description).toMatch(
      /64.*1000.*trim/,
    );
    expect(spec.paths['/chia_takeOffer'].post.description).toContain(
      'transaction ID',
    );
    expect(schemas.Handle.description).toMatch(
      /status.*changed.*resolved address.*verification.*previousAddress.*null/,
    );
    expect(spec.info.description).toContain('error.data');
    expect(requestError(new Error()).code).toBe(USER_REJECTED_ERROR.code);
    expect(spec.info.description).toContain(String(USER_REJECTED_ERROR.code));
    expect(spec.info.description).toContain('recipients');
    expect(spec.info.description).toContain('too_many_pending_requests');
    expect(spec.info.description).toContain('unsigned 32-bit');
    expect(spec.info.description).toContain('unsigned 64-bit');
    expect(spec.paths['/chia_addContact'].post.description).toContain('@alice');
    for (const name of ['chia_resolveHandle', 'chia_getHandle']) {
      expect(spec.paths['/' + name].post.description).toContain('3–63');
      expect(spec.paths['/' + name].post.description).toMatch(
        /20.*rate_limited/,
      );
    }
  });

  it('explains offer reservations and unknown partial offer terms', () => {
    expect(spec.paths['/chia_createOffer'].post.description).toMatch(
      /royalties.*request-only.*fee/i,
    );
    expect(schemas.AssetAmount.description).toMatch(/nft1.*option1.*1/);
    expect(schemas.OfferAsset.description).toMatch(/requested.*"0"/);
    expect(
      spec.paths['/chip0002_filterUnlockedCoins'].post.description,
    ).toMatch(/excludes.*mempool.*reserved.*chip0002_getAssetCoins/);
    expect(spec.paths['/chia_importOffer'].post.description).toMatch(
      /maker.*reserves/,
    );
    expect(spec.paths['/chia_takeOffer'].post.description).toMatch(
      /requiredFee.*network/,
    );
    expect(spec.paths['/chia_createPartialOffer'].post.description).toMatch(
      /confirm.*expir/i,
    );
    expect(spec.paths['/chia_createOffer'].post.description).toMatch(
      /reserves.*coins/,
    );
    expect(spec.paths['/chia_createPartialOffer'].post.description).toMatch(
      /different.*minRequestAmount/,
    );
    expect(spec.paths['/chia_cancelOffer'].post.description).toContain(
      'unknown terms',
    );
    expect(schemas.Offer.description).toMatch(/isVerified.*"0".*placeholder/);
    expect(schemas.Offer.description).toMatch(
      /original.*remainingOfferedAmount.*remainingRequestedAmount/,
    );
  });

  it('distinguishes watch-only balance queries from building coin puzzles', () => {
    expect(spec.paths['/chip0002_getAssetCoins'].post.description).toMatch(
      /puzzles.*externally tracked.*fail.*watch-only/,
    );
    expect(spec.paths['/chip0002_getAssetBalance'].post.description).toMatch(
      /watch-only.*no spendable coins/,
    );
    expect(spec.paths['/chia_getWalletBalances'].post.description).toMatch(
      /watch-only.*positive selectable balance.*cannot sign/,
    );
  });

  it('links offer lists and individual results to the same documented offer', () => {
    const offer = { $ref: '#/components/schemas/Offer' };
    const { post } = spec.paths['/chia_getOfferRecord'];
    expect(post.responses['200'].content['application/json'].schema).toEqual(
      offer,
    );
    expect(schemas.chia_getAllOffersResult).toMatchObject({
      properties: { offers: { items: offer } },
    });
    expect(schemas.Offer.description).toBeTruthy();
    for (const name of ['chia_getAllOffers', 'chia_getOfferRecord']) {
      const { post } = spec.paths['/' + name];
      expect(post['x-sage-approval']).toBe('includeOfferData');
      expect(post.description).toContain('includeOfferData');
    }
  });
});
