import { CircleHelp } from 'lucide-react';
import { useId } from 'react';
import { resolveBackgroundTintWithAlpha } from '../../presentation';

export function CapabilityHelp({
  description,
}: {
  description: string | null;
}) {
  const descriptionId = useId();
  if (!description) return null;

  return (
    <span className='inline-flex shrink-0 group'>
      <button
        type='button'
        className='rounded-xs p-0.5 text-muted-foreground transition-colors hover:text-foreground'
        onClick={(event) => event.preventDefault()}
        aria-label='Permission details'
        aria-describedby={descriptionId}
      >
        <CircleHelp className='h-3.5 w-3.5' />
      </button>

      <span
        id={descriptionId}
        role='tooltip'
        className='pointer-events-none absolute bottom-full left-1/2 z-50 hidden w-[min(18rem,100%)] -translate-x-1/2 rounded-md border p-2 text-left text-xs text-popover-foreground shadow-md group-hover:block group-focus-within:block'
        style={{
          background: resolveBackgroundTintWithAlpha(),
          backdropFilter: 'blur(16px)',
        }}
      >
        {description}
      </span>
    </span>
  );
}
