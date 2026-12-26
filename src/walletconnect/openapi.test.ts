import { describe, expect, it } from 'vitest';
import { z } from 'zod';
import {
  requiresApproval,
  walletConnectCommands,
  type WalletConnectCommand,
} from './commands';
import { walletConnectOpenApi } from './openapi';

const spec = walletConnectOpenApi('1.2.3');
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
  it('publishes one documented operation per method at the release version', () => {
    expect(spec.openapi).toBe('3.1.0');
    expect(spec.info.version).toBe('1.2.3');
    expect(Object.keys(spec.paths).sort()).toEqual(
      names.map((name) => '/' + name).sort(),
    );
  });

  it.each(names)('describes the params, result and approval for %s', (name) => {
    const { paramsType, returnType } = walletConnectCommands[name];
    const { post } = spec.paths['/' + name];
    expect(post.operationId).toBe(name);
    expect(post.summary).toBeTruthy();
    expect(post.requestBody.required).toBe(
      !paramsType.safeParse(undefined).success,
    );
    const { example, schema } = post.requestBody.content['application/json'];
    if (example !== undefined)
      expect(paramsType.parse(example)).toEqual(example);
    expect(expand(schema)).toEqual(
      expand(z.toJSONSchema(paramsType, { io: 'input' })),
    );
    expect(
      expand(post.responses['200'].content['application/json'].schema),
    ).toEqual(expand(z.toJSONSchema(returnType, { io: 'output' })));
    const approval = post['x-sage-approval'];
    expect(approval === 'required').toBe(requiresApproval(name, {}));
    expect(approval !== 'none').toBe(
      requiresApproval(name, { includeOfferData: true }),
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
