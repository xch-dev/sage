import { ChoiceRow, Panel } from '@/components/PageLayout';
import { Trans } from '@lingui/react/macro';
import { Eye, KeyRound, WalletIcon } from 'lucide-react';
import { useNavigate } from 'react-router-dom';

/** Every way to get a wallet into Sage. */
export function AddWalletChoices() {
  const navigate = useNavigate();

  return (
    <>
      <Panel title={<Trans>Create new</Trans>}>
        <ChoiceRow
          icon={WalletIcon}
          title={<Trans>Wallet</Trans>}
          description={
            <Trans>
              One seed phrase controls everything. Free and ready right away.
            </Trans>
          }
          onClick={() => navigate('/create')}
        />
      </Panel>
      <Panel title={<Trans>Add one you already have</Trans>}>
        <ChoiceRow
          icon={KeyRound}
          title={<Trans>Seed phrase or key</Trans>}
          description={
            <Trans>12 or 24 words, a private key or a public key</Trans>
          }
          onClick={() => navigate('/import')}
        />
        <ChoiceRow
          icon={Eye}
          title={<Trans>Addresses to watch</Trans>}
          description={<Trans>See balances without being able to spend</Trans>}
          onClick={() => navigate('/import/addresses')}
        />
      </Panel>
    </>
  );
}
