import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { cn } from '@/lib/utils';
import { type ComponentPropsWithoutRef, useRef, useState } from 'react';

interface Props extends ComponentPropsWithoutRef<'div'> {
  name: string;
  isTab?: boolean;
  dragging?: boolean;
}

export function AppNameButton({
  name,
  isTab = false,
  dragging = false,
  className,
  ...props
}: Props) {
  const buttonRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  function handleOpenChange(nextOpen: boolean) {
    const label = buttonRef.current?.querySelector('[data-app-name]');
    setOpen(
      nextOpen && !dragging && !!label && label.scrollWidth > label.clientWidth,
    );
  }

  return (
    <Tooltip
      open={open}
      onOpenChange={handleOpenChange}
      disableHoverableContent
    >
      <TooltipTrigger asChild>
        <div
          ref={buttonRef}
          role='button'
          className={cn(
            'focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring',
            className,
          )}
          {...props}
        />
      </TooltipTrigger>
      {/* Stay above the native app webview and leave the tab close button visible. */}
      <TooltipContent
        side='bottom'
        align={isTab ? 'end' : 'center'}
        alignOffset={isTab ? 36 : 0}
        sideOffset={isTab ? -4 : 4}
        className={cn(
          'pointer-events-none max-w-(--radix-tooltip-content-available-width) wrap-anywhere',
          isTab &&
            'min-w-[calc(var(--radix-tooltip-trigger-width)-2.5rem)] -translate-y-full px-2 py-1 text-center',
        )}
      >
        {name}
      </TooltipContent>
    </Tooltip>
  );
}
