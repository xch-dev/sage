import { cn } from '@/lib/utils';
import { WalletIcon } from 'lucide-react';

/** A wallet's emoji, or a plain icon if it has none. The name is always shown next to it, so
 *  screen readers skip it. */
export function WalletEmoji({
  emoji,
  className,
}: {
  emoji: string | null | undefined;
  /** Sets the size, as a text size. */
  className?: string;
}) {
  return (
    <span
      aria-hidden='true'
      className={cn(
        'inline-flex h-[1.25em] w-[1.25em] shrink-0 items-center justify-center text-xl leading-none',
        className,
      )}
    >
      {emoji || (
        <WalletIcon className='h-[0.8em] w-[0.8em] text-muted-foreground' />
      )}
    </span>
  );
}
