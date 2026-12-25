import Layout from '@/components/Layout';
import { useVault } from '@/contexts/VaultContext';
import { isCreatingVault } from '@/lib/vaults';
import { Navigate, Outlet } from 'react-router-dom';

export default function Wallet() {
  const { vault } = useVault();

  // It has no address and can't do anything until it exists.
  if (isCreatingVault(vault)) return <Navigate to='/vault/new' replace />;

  return (
    <Layout>
      <Outlet />
    </Layout>
  );
}
