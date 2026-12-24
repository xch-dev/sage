import { CopyTextButton } from '@/components/CopyButton';
import StyledQRCode from '@/components/StyledQrCode';
import { Trans } from '@lingui/react/macro';

// Kept out of the component, since the QR code is drawn again when any of them changes.
const cornersSquareOptions = { type: 'extra-rounded' } as const;
const dotsOptions = { type: 'rounded', color: '#000000' } as const;
const qrOptions = { errorCorrectionLevel: 'M' } as const;

/** An address to give to someone: as a QR code, in full, and ready to copy. */
export function AddressCard({ address }: { address: string }) {
  return (
    <div className='space-y-4'>
      <div className='mx-auto w-full max-w-56 overflow-hidden rounded-lg'>
        <StyledQRCode
          data={address}
          qrOptions={qrOptions}
          cornersSquareOptions={cornersSquareOptions}
          dotsOptions={dotsOptions}
        />
      </div>
      <p className='rounded-md border p-3 text-center font-mono text-sm break-all'>
        {address}
      </p>
      <CopyTextButton className='h-11 w-full' value={address}>
        <Trans>Copy Address</Trans>
      </CopyTextButton>
    </div>
  );
}
