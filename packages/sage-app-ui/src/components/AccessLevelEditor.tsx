import { useId } from 'react';
import type { AccessLevel } from 'sage-system-app-sdk';

export type AccessLevelEditorLabels = {
  heading: string;
  useLevel: string;
  chooseIndividually: string;
  readOnly: string;
  readOnlyDescription: string;
  transact: string;
  transactDescription: string;
  fixed: string;
  replaces: string;
};

const defaultLabels: AccessLevelEditorLabels = {
  heading: 'Wallet access',
  useLevel: 'Use a level',
  chooseIndividually: 'Choose individually',
  readOnly: 'Read only',
  readOnlyDescription:
    'See balances, coins, transactions, public keys, saved token names, handles Sage already verified and your address book.',
  transact: 'Transact',
  transactDescription:
    'Also send, sign, make offers and look up handles online. Sage asks you each time, except to look up a handle or broadcast a transaction that is already signed.',
  fixed: "This app can't ask for more. Only you can change its access.",
  replaces:
    'Saving replaces the wallet permissions you chose individually. Its other permissions and websites stay as you set them.',
};

export const ACCESS_LEVELS: AccessLevel[] = ['readOnly', 'transact'];

interface AccessLevelEditorProps {
  /** Null to choose permissions individually, undefined until the user picks. */
  level: AccessLevel | null | undefined;
  onLevelChange: (level: AccessLevel | null) => void;
  /** Why a level can't be picked. */
  unavailable?: Partial<Record<AccessLevel, string>>;
  /** Whether saving a level replaces permissions chosen individually. */
  replaces?: boolean;
  disabled?: boolean;
  labels?: Partial<AccessLevelEditorLabels>;
}

export function AccessLevelEditor({
  level,
  onLevelChange,
  unavailable = {},
  replaces = false,
  disabled = false,
  labels: labelOverrides,
}: AccessLevelEditorProps) {
  const id = useId();
  const labels = { ...defaultLabels, ...labelOverrides };
  const usesLevel = level !== null;
  const firstAvailable = ACCESS_LEVELS.find((option) => !unavailable[option]);

  const noLevelReason =
    level || firstAvailable
      ? undefined
      : unavailable[ACCESS_LEVELS[ACCESS_LEVELS.length - 1]];

  const mode = (selected: boolean) =>
    [
      'rounded-lg border px-3 py-2 text-sm font-medium transition-colors disabled:opacity-60',
      selected
        ? 'border-primary bg-primary text-primary-foreground'
        : 'border-border hover:bg-muted',
    ].join(' ');

  return (
    <div role='group' aria-labelledby={`${id}-heading`} className='space-y-3'>
      <div id={`${id}-heading`} className='text-sm font-medium'>
        {labels.heading}
      </div>

      <div className='flex flex-wrap gap-2'>
        <button
          type='button'
          aria-pressed={Boolean(level)}
          disabled={disabled || !firstAvailable}
          onClick={() =>
            !level && firstAvailable && onLevelChange(firstAvailable)
          }
          aria-describedby={noLevelReason ? `${id}-no-level` : undefined}
          className={mode(Boolean(level))}
        >
          {labels.useLevel}
        </button>
        <button
          type='button'
          aria-pressed={!usesLevel}
          disabled={disabled}
          onClick={() => usesLevel && onLevelChange(null)}
          className={mode(!usesLevel)}
        >
          {labels.chooseIndividually}
        </button>
      </div>

      {noLevelReason ? (
        <p id={`${id}-no-level`} className='text-sm text-muted-foreground'>
          No level is enough. {noLevelReason}
        </p>
      ) : null}

      {usesLevel && !noLevelReason ? (
        <>
          <div className='overflow-hidden rounded-xl border border-border'>
            {ACCESS_LEVELS.map((option, index) => {
              const reason = unavailable[option];
              const off = disabled || reason !== undefined;
              return (
                <label
                  key={option}
                  className={[
                    'flex items-start gap-3 p-3 transition-colors',
                    index > 0 ? 'border-t border-border' : '',
                    off
                      ? 'cursor-not-allowed'
                      : 'cursor-pointer hover:bg-muted/70',
                  ].join(' ')}
                >
                  <input
                    type='radio'
                    name={id}
                    aria-label={labels[option]}
                    aria-describedby={`${id}-${option}`}
                    disabled={off}
                    checked={level === option}
                    onChange={() => onLevelChange(option)}
                    className='mt-0.5 h-4 w-4 shrink-0 disabled:opacity-60'
                  />
                  <div className='min-w-0'>
                    <div
                      className={[
                        'text-sm font-medium',
                        off ? 'opacity-60' : '',
                      ].join(' ')}
                    >
                      {labels[option]}
                    </div>
                    <div
                      id={`${id}-${option}`}
                      className='text-sm text-muted-foreground'
                    >
                      {reason ?? labels[`${option}Description`]}
                    </div>
                  </div>
                </label>
              );
            })}
          </div>
          {level ? (
            <p className='text-sm text-muted-foreground'>
              {labels.fixed}
              {replaces ? ` ${labels.replaces}` : null}
            </p>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
