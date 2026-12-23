import Container from '@/components/Container';
import Header from '@/components/Header';
import { Column } from '@/components/PageLayout';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { PropsWithChildren, ReactNode } from 'react';
import { Navigate } from 'react-router-dom';

/** A page for one thing that's done to the open vault. Everything that isn't possible right now goes
 *  back to the keys page, which says why. */
export function VaultPage({
  title,
  onBack,
  isPossible,
  children,
}: PropsWithChildren<{
  title: ReactNode;
  onBack: () => void;
  isPossible: boolean;
}>) {
  const { wallet, isVault } = useWallet();
  const { vault } = useVault();

  if (wallet && !isVault) return <Navigate to='/wallet' replace />;
  if (vault && !isPossible) return <Navigate to='/keys' replace />;

  return (
    <>
      <Header title={title} back={onBack} />
      <Container>
        <Column>{vault && children}</Column>
      </Container>
    </>
  );
}
