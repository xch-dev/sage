import { ChoiceRow, Panel } from '@/components/PageLayout';
import { Trans } from '@lingui/react/macro';
import { Eye, KeyRound, Vault, WalletIcon } from 'lucide-react';
import { useNavigate } from 'react-router-dom';

/** Every way to get a wallet into Sage. */
export function AddWalletChoices() {
  const navigate = useNavigate();

  return (
    <>
      <Panel title={<Trans>Create New</Trans>}>
        <ChoiceRow
          icon={WalletIcon}
          title={<Trans>Wallet</Trans>}
          description={<Trans>Start with a new seed phrase</Trans>}
          onClick={() => navigate('/create')}
        />
        <ChoiceRow
          icon={Vault}
          title={<Trans>Vault</Trans>}
          description={
            <Trans>
              Has a second key that gets you back in if you lose the first.
              Another wallet pays to create it.
            </Trans>
          }
          onClick={() => navigate('/create/vault')}
        />
      </Panel>
      <Panel title={<Trans>Import Existing</Trans>}>
        <ChoiceRow
          icon={KeyRound}
          title={<Trans>Seed Phrase or Key</Trans>}
          description={
            <Trans>12 or 24 words, a private key, or a public key</Trans>
          }
          onClick={() => navigate('/import')}
        />
        <ChoiceRow
          icon={Vault}
          title={<Trans>Vault</Trans>}
          description={
            <Trans>By its recovery words, vault ID, or recovery kit</Trans>
          }
          onClick={() => navigate('/import/vault')}
        />
        <ChoiceRow
          icon={Eye}
          title={<Trans>Addresses to Watch</Trans>}
          description={<Trans>See balances without being able to spend</Trans>}
          onClick={() => navigate('/import/addresses')}
        />
      </Panel>
    </>
  );
}
