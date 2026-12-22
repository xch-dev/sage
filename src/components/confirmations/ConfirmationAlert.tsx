import { LucideIcon } from 'lucide-react';
import { ReactNode } from 'react';

export type AlertVariant = 'info' | 'warning' | 'danger' | 'success';

interface ConfirmationAlertProps {
  icon: LucideIcon;
  title: ReactNode;
  children: ReactNode;
  variant?: AlertVariant;
}

const variantStyles = {
  info: 'tone-info',
  warning: 'tone-warning',
  danger: 'tone-danger',
  success: 'tone-success',
};

export function ConfirmationAlert({
  icon: Icon,
  title,
  children,
  variant = 'info',
}: ConfirmationAlertProps) {
  return (
    <div className={`rounded-md border p-3 text-sm ${variantStyles[variant]}`}>
      <div className='font-medium mb-1 flex items-center gap-1.5'>
        <Icon className='h-4 w-4 shrink-0' aria-hidden='true' />
        {title}
      </div>
      <div>{children}</div>
    </div>
  );
}
