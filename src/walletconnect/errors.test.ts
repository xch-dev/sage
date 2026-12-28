import { describe, expect, it } from 'vitest';
import { requestError, WalletConnectError } from './errors';

describe('requestError', () => {
  it("passes on a WalletConnectError's code", () => {
    expect(requestError(new WalletConnectError('Gone', 'not_found'))).toEqual({
      code: 4001,
      message: 'Gone',
      data: JSON.stringify({ code: 'not_found' }),
    });
  });

  it('passes on the recipients that could not be used', () => {
    const recipients = [{ address: 'xch1abc', reason: 'moved' }];
    const error = Object.assign(new Error('Bad recipient'), { recipients });

    expect(requestError(error)).toEqual({
      code: 4001,
      message: 'Bad recipient',
      data: JSON.stringify({ recipients }),
    });
  });

  it('uses the reason of an error that is not an Error', () => {
    expect(requestError({ reason: 'Wallet locked' })).toEqual({
      code: 4001,
      message: 'Wallet locked',
    });
  });

  it('falls back to a generic message', () => {
    expect(requestError('oops')).toEqual({
      code: 4001,
      message: 'Request failed',
    });
  });
});
