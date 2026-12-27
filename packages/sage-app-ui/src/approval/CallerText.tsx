import type { ReactNode } from 'react';

interface Props {
  title: string;
  /** Says who wrote the text, for a caller that could pass it off as Sage's. */
  label?: string;
  children: ReactNode;
}

/** Text the caller wrote, in full. Labelled text scrolls, so it can't push the rest away. */
export function CallerText({ title, label, children }: Props) {
  return (
    <div className='rounded-xl border bg-background/70 p-3'>
      <div className='mb-2 text-xs font-medium uppercase tracking-wide text-muted-foreground'>
        {title}
        {label ? <span className='normal-case'> · {label}</span> : null}
      </div>
      {label ? (
        <div
          className='max-h-40 overflow-y-auto'
          role='region'
          aria-label={`${title}, ${label}`}
          tabIndex={0}
        >
          {children}
        </div>
      ) : (
        children
      )}
    </div>
  );
}
