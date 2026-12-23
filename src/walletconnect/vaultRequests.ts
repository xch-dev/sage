import { commands } from '@/bindings';
import { Params, WalletConnectCommand } from './commands';
import { signedCoinSpends } from './commands/chip0002';

/**
 * Throws if the open vault won't do what a site asks for, whatever the user says. That's found out
 * before asking, since a transaction that can't be checked can't be shown truthfully either.
 */
export async function assertVaultCanAnswer(
  method: WalletConnectCommand,
  params: unknown,
) {
  switch (method) {
    case 'chip0002_signMessage':
      throw new Error(
        'This wallet is a vault, whose address has no public key. Use chia_signMessageByAddress instead',
      );
    case 'chip0002_signCoinSpends':
      await commands.viewCoinSpends({
        coin_spends: signedCoinSpends(
          params as Params<'chip0002_signCoinSpends'>,
        ),
        for_signing: true,
      });
  }
}
