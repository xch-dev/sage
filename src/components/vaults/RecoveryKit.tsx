import { CopyButton } from '@/components/CopyButton';
import { Button } from '@/components/ui/button';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { saveRecoveryKit } from '@/lib/vaults';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { Download } from 'lucide-react';
import { useState } from 'react';
import { toast } from 'react-toastify';

/** The open vault's ID and a button for its recovery kit, which are both enough to find it again. */
export function RecoveryKit({
  vaultId,
  name,
}: {
  vaultId: string;
  name: string;
}) {
  const { addError } = useErrors();
  const [isSaving, setIsSaving] = useState(false);

  const save = () => {
    setIsSaving(true);
    saveRecoveryKit(name)
      .then((isSaved) => isSaved && toast.success(t`Recovery kit saved`))
      .catch((error) => addError(toCustomError(error)))
      .finally(() => setIsSaving(false));
  };

  return (
    <>
      <div className='space-y-1.5'>
        <p className='text-sm font-medium'>
          <Trans>Vault ID</Trans>
        </p>
        <div className='flex items-center gap-2 rounded-md border py-1 pr-1 pl-3'>
          <span className='min-w-0 flex-1 font-mono text-xs break-all'>
            {vaultId}
          </span>
          <CopyButton
            value={vaultId}
            aria-label={t`Copy vault ID`}
            className='shrink-0'
          />
        </div>
      </div>
      <Button
        type='button'
        variant='outline'
        className='h-11 w-full sm:h-9'
        disabled={isSaving}
        onClick={save}
      >
        <Download className='mr-2 h-4 w-4' aria-hidden='true' />
        <Trans>Save recovery kit file</Trans>
      </Button>
    </>
  );
}
