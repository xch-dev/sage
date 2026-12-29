import * as Tooltip from '@radix-ui/react-tooltip';
import { CircleHelp } from 'lucide-react';
import { useState } from 'react';
import { resolveBackgroundTintWithAlpha } from '../../presentation';

export function CapabilityHelp({
  description,
}: {
  description: string | null;
}) {
  const [open, setOpen] = useState(false);
  if (!description) return null;

  return (
    <Tooltip.Provider delayDuration={150}>
      <Tooltip.Root open={open} onOpenChange={setOpen}>
        <Tooltip.Trigger
          type='button'
          className='shrink-0 rounded-xs p-0.5 text-muted-foreground transition-colors hover:text-foreground'
          onClick={(event) => {
            event.preventDefault();
            setOpen(true);
          }}
          aria-label='Permission details'
        >
          <CircleHelp className='h-3.5 w-3.5' />
        </Tooltip.Trigger>

        <Tooltip.Portal>
          <Tooltip.Content
            side='top'
            sideOffset={6}
            collisionPadding={16}
            className='z-50 w-[min(18rem,calc(100vw-2rem))] rounded-md border p-2 text-left text-xs text-popover-foreground shadow-md'
            style={{
              background: resolveBackgroundTintWithAlpha(),
              backdropFilter: 'blur(16px)',
            }}
          >
            {description}
          </Tooltip.Content>
        </Tooltip.Portal>
      </Tooltip.Root>
    </Tooltip.Provider>
  );
}
