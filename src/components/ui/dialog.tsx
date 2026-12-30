import { i18n } from '@lingui/core';
import { msg } from '@lingui/core/macro';
import { LinguiContext } from '@lingui/react';
import * as DialogPrimitive from '@radix-ui/react-dialog';
import { Cross2Icon } from '@radix-ui/react-icons';
import * as React from 'react';

import { useInsets } from '@/contexts/SafeAreaContext';
import { cn } from '@/lib/utils';
import { useTheme } from 'theme-o-rama';

// Startup errors can open outside the app's provider, before any catalog loads.
function CloseLabel() {
  const instance = React.useContext(LinguiContext)?.i18n ?? i18n;
  if (!instance.locale) return 'Close';
  return instance._({ ...msg`Close`, message: 'Close' });
}

const Dialog = DialogPrimitive.Root;

const DialogTrigger = DialogPrimitive.Trigger;

const DialogPortal = DialogPrimitive.Portal;

const DialogClose = DialogPrimitive.Close;

const DialogOverlay = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Overlay>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Overlay>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Overlay
    ref={ref}
    className={cn(
      'fixed inset-0 z-50 bg-black/80  data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0',
      className,
    )}
    onClick={(e) => {
      e.stopPropagation();
    }}
    {...props}
  />
));
DialogOverlay.displayName = DialogPrimitive.Overlay.displayName;

const DialogContent = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Content>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content> & {
    closeDisabled?: boolean;
    /** `sheet` fills the screen on phones, for a header, a part that scrolls and a footer. */
    variant?: 'default' | 'sheet';
  }
>(
  (
    {
      className,
      children,
      style,
      closeDisabled,
      variant = 'default',
      ...props
    },
    ref,
  ) => {
    const { currentTheme } = useTheme();
    const insets = useInsets();

    // Apply theme-aware background styles
    const themeStyles: React.CSSProperties = {
      backgroundImage: currentTheme?.backgroundImage
        ? `url(${currentTheme.backgroundImage})`
        : undefined,
      backgroundSize: currentTheme?.backgroundImage ? 'cover' : undefined,
      backgroundPosition: currentTheme?.backgroundImage ? 'center' : undefined,
      backgroundRepeat: currentTheme?.backgroundImage ? 'no-repeat' : undefined,
    };

    if (currentTheme?.backgroundImage) {
      themeStyles.backgroundColor =
        currentTheme?.inherits === 'dark'
          ? 'rgba(0, 0, 0, 0.5)'
          : 'rgba(255, 255, 255, 0.5)';
      themeStyles.backgroundBlendMode = 'overlay';
    }

    // Merge theme styles with any custom styles passed as props
    const mergedStyles = {
      ...themeStyles,
      // Filling the screen puts it under the status and navigation bars.
      ...(variant === 'sheet' && {
        paddingTop: insets.top || 'env(safe-area-inset-top)',
        paddingBottom: insets.bottom || 'env(safe-area-inset-bottom)',
      }),
      ...style,
    };

    return (
      <DialogPortal>
        <DialogOverlay />
        <DialogPrimitive.Content
          ref={ref}
          className={cn(
            'fixed left-[50%] top-[50%] z-50 grid w-full md:max-w-lg max-w-sm translate-x-[-50%] translate-y-[-50%] gap-4 border bg-card p-6 text-card-foreground shadow-lg duration-200 max-h-[85vh] overflow-y-auto data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 rounded-lg',
            variant === 'sheet' &&
              'flex h-full max-h-none max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0 md:h-auto md:max-h-[88vh] md:max-w-[500px] md:rounded-lg md:border',
            className,
          )}
          style={mergedStyles}
          {...props}
        >
          {children}
          <DialogPrimitive.Close
            disabled={closeDisabled}
            className='absolute right-4 top-4 rounded-sm opacity-70 ring-offset-background transition-opacity hover:opacity-100 focus:outline-hidden focus:ring-2 focus:ring-ring focus:ring-offset-2 disabled:pointer-events-none data-[state=open]:bg-accent data-[state=open]:text-muted-foreground'
          >
            <Cross2Icon className='h-4 w-4' />
            <span className='sr-only'>
              <CloseLabel />
            </span>
          </DialogPrimitive.Close>
        </DialogPrimitive.Content>
      </DialogPortal>
    );
  },
);
DialogContent.displayName = DialogPrimitive.Content.displayName;

const DialogHeader = ({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn('flex flex-col space-y-1.5 sm:text-left', className)}
    {...props}
  />
);
DialogHeader.displayName = 'DialogHeader';

const DialogFooter = ({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn('flex flex-row justify-end space-x-4', className)}
    {...props}
  />
);
DialogFooter.displayName = 'DialogFooter';

const DialogTitle = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Title>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Title>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Title
    ref={ref}
    className={cn(
      'text-lg font-semibold leading-none tracking-tight font-heading pr-4',
      className,
    )}
    {...props}
  />
));
DialogTitle.displayName = DialogPrimitive.Title.displayName;

const DialogDescription = React.forwardRef<
  React.ElementRef<typeof DialogPrimitive.Description>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Description>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Description
    ref={ref}
    className={cn('text-sm text-muted-foreground', className)}
    {...props}
  />
));
DialogDescription.displayName = DialogPrimitive.Description.displayName;

export {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogOverlay,
  DialogPortal,
  DialogTitle,
  DialogTrigger,
};
