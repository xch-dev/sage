import { AddWalletChoices } from '@/components/AddWalletChoices';
import Container from '@/components/Container';
import Header from '@/components/Header';
import { Column } from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { Trans } from '@lingui/react/macro';
import { useNavigate } from 'react-router-dom';

export default function AddWallet() {
  const navigate = useNavigate();

  return (
    <SafeAreaView>
      <Header title={<Trans>Add a wallet</Trans>} back={() => navigate('/')} />
      <Container>
        <Column>
          <AddWalletChoices />
        </Column>
      </Container>
    </SafeAreaView>
  );
}
