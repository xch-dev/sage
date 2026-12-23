import { ReactNode } from 'react';
import { cn } from '@/lib/utils';

interface BannerProps {
  message: string;
  icon?: ReactNode;
  'aria-label'?: string;
  /** Whether something has to be done about it soon. */
  isUrgent?: boolean;
  className?: string;
}

export function Banner({
  message,
  icon,
  isUrgent = false,
  className,
  'aria-label': ariaLabel,
}: BannerProps) {
  return (
    <div
      className={cn(
        'flex items-center gap-2 border-b px-4 py-1.5 text-xs',
        // Color utilities would override the tone.
        isUrgent ? 'tone-danger' : 'bg-muted text-muted-foreground',
        className,
      )}
      role='status'
      aria-label={ariaLabel}
      aria-live='polite'
      aria-atomic='true'
    >
      {icon ? icon : null}
      <span>{message}</span>
    </div>
  );
}
