import { useWalletState } from '@/state';
import { t } from '@lingui/core/macro';
import { AddressItem } from './AddressItem';
import { NoAddressYet } from './NoAddressYet';

export function ReceiveAddress({ className }: { className?: string }) {
  const { receive_address } = useWalletState().sync;

  if (!receive_address || receive_address === 'Unknown') {
    return (
      <div className={className}>
        <NoAddressYet />
      </div>
    );
  }

  return (
    <AddressItem
      address={receive_address}
      className={className}
      label={t`Receive Address`}
      hideLabel={true}
      inputClassName='focus-visible:ring-0 focus-visible:ring-offset-0'
      truncateMiddle={true}
    />
  );
}
