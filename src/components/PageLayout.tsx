import { Card, CardContent } from '@/components/ui/card';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { cn } from '@/lib/utils';
import { Trans } from '@lingui/react/macro';
import { ChevronDown, ChevronRight, type LucideIcon } from 'lucide-react';
import {
  useId,
  useState,
  type PropsWithChildren,
  type ReactNode,
  type Ref,
} from 'react';

/** The narrow column that forms and step-by-step flows sit in. */
export function Column({ children }: PropsWithChildren) {
  return <div className='mx-auto w-full max-w-xl space-y-4'>{children}</div>;
}

interface PanelProps {
  /** Goes to the heading, so that a step-by-step flow can focus it. */
  ref?: Ref<HTMLHeadingElement>;
  title?: ReactNode;
  /** Buttons that go with the title. */
  action?: ReactNode;
  className?: string;
}

/** A bordered card with a heading, for one part of a page. */
export function Panel({
  ref,
  title,
  action,
  className,
  children,
}: PropsWithChildren<PanelProps>) {
  const headingId = useId();

  return (
    <Card
      role={title ? 'group' : undefined}
      aria-labelledby={title ? headingId : undefined}
      className={cn('border', className)}
    >
      <CardContent className='space-y-3 p-4 md:p-5'>
        {(title || action) && (
          <div className='flex items-center justify-between gap-2'>
            <h2
              ref={ref}
              id={headingId}
              tabIndex={ref ? -1 : undefined}
              className='min-w-0 font-heading font-semibold outline-hidden'
            >
              {title}
            </h2>
            {action}
          </div>
        )}
        {children}
      </CardContent>
    </Card>
  );
}

/** A label on the left and its value on the right. */
export function DetailLine({
  label,
  children,
}: PropsWithChildren<{ label: ReactNode }>) {
  return (
    <div className='flex items-start justify-between gap-4 text-sm'>
      <span className='shrink-0 text-muted-foreground'>{label}</span>
      <div className='min-w-0 text-right font-medium wrap-anywhere'>
        {children}
      </div>
    </div>
  );
}

/** The buttons at the end of a page or dialog. They stack on phones, with the main one on top. */
export function ActionBar({
  className,
  children,
}: PropsWithChildren<{ className?: string }>) {
  return (
    <div
      className={cn(
        'flex flex-col-reverse gap-2 [&>button]:h-auto [&>button]:min-h-11 [&>button]:whitespace-normal sm:flex-row sm:justify-end sm:[&>button]:min-h-9',
        className,
      )}
    >
      {children}
    </div>
  );
}

/** How far through a step-by-step flow the user is. `current` starts at 0. */
export function Steps({
  current,
  names,
}: {
  current: number;
  names: string[];
}) {
  const step = current + 1;
  const count = names.length;
  const name = names[current];

  return (
    <div className='space-y-2'>
      <div className='flex gap-1.5' aria-hidden='true'>
        {names.map((name, index) => (
          <div
            key={name}
            className={`h-1.5 flex-1 rounded-full ${index <= current ? 'bg-primary' : 'bg-muted'}`}
          />
        ))}
      </div>
      <p className='text-sm text-muted-foreground'>
        <Trans>
          Step {step} of {count} · {name}
        </Trans>
      </p>
    </div>
  );
}

interface ChoiceRowProps {
  icon: LucideIcon;
  title: ReactNode;
  description: ReactNode;
  onClick: () => void;
}

/** A button that leads somewhere, with a line about what's there. */
export function ChoiceRow({
  icon: Icon,
  title,
  description,
  onClick,
}: ChoiceRowProps) {
  return (
    <button
      type='button'
      onClick={onClick}
      className='flex w-full items-center gap-3 rounded-lg border p-3 text-left transition-colors hover:border-foreground/60 focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring'
    >
      <span className='flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-muted text-foreground'>
        <Icon className='h-4 w-4' aria-hidden='true' />
      </span>
      <span className='min-w-0 flex-1 text-sm'>
        <span className='block font-medium'>{title}</span>
        <span className='block text-muted-foreground'>{description}</span>
      </span>
      <ChevronRight
        className='h-4 w-4 shrink-0 text-muted-foreground'
        aria-hidden='true'
      />
    </button>
  );
}

/** Something to know about, that doesn't lead anywhere. */
export function InfoRow({
  icon: Icon,
  title,
  description,
  children,
}: PropsWithChildren<Omit<ChoiceRowProps, 'onClick'>>) {
  return (
    <div className='flex items-start gap-3 rounded-lg border p-3'>
      <span className='flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-muted text-foreground'>
        <Icon className='h-4 w-4' aria-hidden='true' />
      </span>
      <div className='min-w-0 flex-1 text-sm'>
        <div className='font-medium'>{title}</div>
        <div className='text-muted-foreground'>{description}</div>
        {children}
      </div>
    </div>
  );
}

/** A setting that's either on or off. */
export function SwitchRow({
  label,
  description,
  checked,
  onChange,
}: {
  label: ReactNode;
  description?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();
  const descriptionId = description ? `${id}-description` : undefined;

  return (
    <div className='flex items-center justify-between gap-4'>
      <div className='space-y-1'>
        <Label htmlFor={id}>{label}</Label>
        {description && (
          <p id={descriptionId} className='text-sm text-muted-foreground'>
            {description}
          </p>
        )}
      </div>
      <Switch
        id={id}
        aria-describedby={descriptionId}
        checked={checked}
        onCheckedChange={onChange}
      />
    </div>
  );
}

interface DisclosureProps {
  label: ReactNode;
  defaultOpen?: boolean;
  /** Set together with `onOpenChange` to open it from outside, such as to show an error in it. */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

/** Options or details that most people don't need, hidden until they're asked for. */
export function Disclosure({
  label,
  defaultOpen = false,
  open: controlledOpen,
  onOpenChange,
  children,
}: PropsWithChildren<DisclosureProps>) {
  const [ownOpen, setOwnOpen] = useState(defaultOpen);
  const open = controlledOpen ?? ownOpen;
  const setOpen = onOpenChange ?? setOwnOpen;
  const contentId = useId();

  return (
    <div className='rounded-lg border'>
      <button
        type='button'
        aria-expanded={open}
        aria-controls={open ? contentId : undefined}
        onClick={() => setOpen(!open)}
        className='flex w-full items-center justify-between gap-3 rounded-lg px-4 py-3 text-left text-sm text-muted-foreground hover:text-foreground focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring'
      >
        <span className='min-w-0'>{label}</span>
        <ChevronDown
          className={`h-4 w-4 shrink-0 transition-transform ${open ? 'rotate-180' : ''}`}
          aria-hidden='true'
        />
      </button>
      {open && (
        <div id={contentId} className='space-y-4 border-t p-4'>
          {children}
        </div>
      )}
    </div>
  );
}
