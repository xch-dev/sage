import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { ComponentProps } from 'react';
import { toast } from 'react-toastify';
import { DropdownMenuItem } from './ui/dropdown-menu';

interface CopyMenuItemProps extends Omit<
  ComponentProps<typeof DropdownMenuItem>,
  'onClick'
> {
  value: string;
  /** What the toast says once it's copied, since the menu closes. */
  message: string;
}

export function CopyMenuItem({ value, message, ...props }: CopyMenuItemProps) {
  const { addError } = useErrors();

  const copy = async () => {
    try {
      await writeText(value);
    } catch (error) {
      addError(toCustomError(error));
      return;
    }
    toast.success(message);
  };

  return (
    <DropdownMenuItem
      {...props}
      onClick={(event) => {
        // The menu can be in a card that opens when it's clicked.
        event.stopPropagation();
        copy();
      }}
    />
  );
}
