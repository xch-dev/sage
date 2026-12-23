import StyledQRCode from '@/components/StyledQrCode';
import { Button } from '@/components/ui/button';
import { useCopied } from '@/hooks/useCopied';
import { Trans } from '@lingui/react/macro';
import { CopyCheckIcon, CopyIcon } from 'lucide-react';

// Kept out of the component, since the QR code is drawn again when any of them changes.
const cornersSquareOptions = { type: 'extra-rounded' } as const;
const dotsOptions = { type: 'rounded', color: '#000000' } as const;
const qrOptions = { errorCorrectionLevel: 'M' } as const;

/** An address to give to someone: as a QR code, in full, and ready to copy. */
export function AddressCard({ address }: { address: string }) {
  const { copied, copy } = useCopied();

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
      <Button className='h-11 w-full' onClick={() => copy(address)}>
        {copied ? (
          <CopyCheckIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        ) : (
          <CopyIcon className='mr-2 h-4 w-4' aria-hidden='true' />
        )}
        <span aria-live='polite'>
          {copied ? <Trans>Copied</Trans> : <Trans>Copy Address</Trans>}
        </span>
      </Button>
    </div>
  );
}
