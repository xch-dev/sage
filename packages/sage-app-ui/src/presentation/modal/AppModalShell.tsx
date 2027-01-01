import {
  type ReactNode,
  useCallback,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { platform } from '@tauri-apps/plugin-os';
import { SystemModalShell } from './SystemModalShell';
import { AppIcon } from '../../components';
import { resolveBackgroundTintWithAlpha } from '../utils';

interface AppModalShellProps {
  title: string;
  appName: string;
  children: ReactNode;
  appIcon?: AppIcon | null;
  description?: string;
  footer?: ReactNode;
  className?: string;
  bodyClassName?: string;
  contentClassName?: string;
  bodyPadded?: boolean;
  requireScrollEnd?: boolean;
  onScrollEndChange?: (reached: boolean) => void;
}

export function AppModalShell({
  title,
  appName,
  appIcon,
  footer,
  children,
  className = '',
  bodyClassName = '',
  contentClassName = '',
  bodyPadded = true,
  requireScrollEnd = false,
  onScrollEndChange,
}: AppModalShellProps) {
  const bodyRef = useRef<HTMLElement | null>(null);
  // Until it's measured, so that the cue doesn't flash over content that fits.
  const [scrolledToEnd, setScrolledToEnd] = useState(true);
  const titleId = useId();
  const isLinux = platform() === 'linux';

  const updateScrolledToEnd = useCallback(() => {
    if (!requireScrollEnd) {
      setScrolledToEnd(true);
      onScrollEndChange?.(true);
      return;
    }

    const body = bodyRef.current;
    if (!body) return;

    const next =
      body.scrollHeight <= body.clientHeight + 2 ||
      body.scrollTop + body.clientHeight >= body.scrollHeight - 2;

    setScrolledToEnd(next);
    onScrollEndChange?.(next);
  }, [requireScrollEnd, onScrollEndChange]);

  useLayoutEffect(() => {
    // Wizard steps reuse this scroll container. Reset it before paint so a
    // shorter next step is not left above WebKit's preserved scroll offset.
    if (bodyRef.current) {
      bodyRef.current.scrollTop = 0;
    }
  }, [requireScrollEnd]);

  useLayoutEffect(() => {
    updateScrolledToEnd();

    // Sage creates the webview tiny and resizes it, and the content can change
    // height, so what fits can change without the user scrolling.
    const observer = new ResizeObserver(updateScrolledToEnd);
    const body = bodyRef.current;
    if (requireScrollEnd && body) {
      for (const element of [body, ...body.children]) observer.observe(element);
    }

    return () => observer.disconnect();
  }, [requireScrollEnd, updateScrolledToEnd]);

  return (
    <SystemModalShell
      contentClassName={['p-0 overflow-hidden', contentClassName].join(' ')}
    >
      <div
        className={[
          'flex min-h-0 flex-col',
          isLinux ? 'h-full' : 'max-h-[min(620px,72vh)]',
          className,
        ].join(' ')}
      >
        <header
          className='grid h-16 shrink-0 grid-cols-[4rem_1fr] border-b border-border'
          style={{
            backgroundColor: resolveBackgroundTintWithAlpha(1),
          }}
        >
          <div className='border-r border-border'>
            <div className='h-full w-full p-1'>
              <AppIcon appName={appName} appIcon={appIcon ?? null} />
            </div>
          </div>

          <div className='flex min-w-0 flex-col justify-center px-3'>
            <div className='truncate text-xs font-medium uppercase tracking-wide text-muted-foreground'>
              {appName}
            </div>

            <h1
              id={titleId}
              className='mt-0.5 truncate text-lg font-semibold text-foreground'
            >
              {title}
            </h1>
          </div>
        </header>

        <main
          ref={bodyRef}
          onScroll={updateScrolledToEnd}
          // Lets the keyboard scroll it.
          tabIndex={requireScrollEnd ? 0 : undefined}
          aria-labelledby={titleId}
          className={[
            'min-h-0 overflow-auto',
            isLinux ? 'flex-1' : '',
            bodyPadded ? 'px-6 py-5' : '',
            requireScrollEnd ? 'pb-10' : '',
            bodyClassName,
          ].join(' ')}
        >
          {children}
        </main>

        {footer ? (
          <footer className='relative shrink-0 border-t border-border px-6 py-3'>
            <div
              className={[
                'pointer-events-none absolute inset-x-0 -top-8 flex items-center justify-center transition-opacity duration-200',
                requireScrollEnd && !scrolledToEnd
                  ? 'opacity-100'
                  : 'opacity-0',
              ].join(' ')}
            >
              <span
                className='animate-bounce rounded-full border border-border px-3 py-0.5 text-sm font-medium text-foreground'
                style={{
                  backgroundColor: resolveBackgroundTintWithAlpha(1),
                }}
              >
                ↓ Scroll for more ↓
              </span>
            </div>

            {footer}
          </footer>
        ) : null}
      </div>
    </SystemModalShell>
  );
}
