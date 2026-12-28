// @vitest-environment jsdom
import { fireEvent, render } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { PermissionRow } from './PermissionRow';

it('keeps permission help outside the checkbox labels without toggling either grant', () => {
  const onToggle = vi.fn();
  const entries = [
    { capability: 'wallet.get_asset_balance', label: 'Balances' },
    { capability: 'wallet.get_token_names', label: 'Token names' },
  ] as const;
  const { getAllByRole, getByRole } = render(
    <>
      {entries.map(({ capability, label }) => (
        <PermissionRow
          key={capability}
          entry={{
            id: capability,
            key: capability,
            kind: 'capability',
            capability,
            label,
            description: `Read ${label}`,
            granted: false,
            required: false,
            sensitivityRank: 4,
          }}
          editable
          onToggle={onToggle}
        />
      ))}
    </>,
  );

  const buttons = getAllByRole('button', { name: 'Permission details' });
  for (const [index, { label }] of entries.entries()) {
    fireEvent.focus(buttons[index]);
    const tooltip = getByRole('tooltip');
    expect(tooltip.textContent).toBe(`Read ${label}`);
    expect(buttons[index].getAttribute('aria-describedby')).toBe(tooltip.id);
    expect(tooltip.closest('label')).toBeNull();
    for (let click = 0; click < 2; click++) {
      fireEvent.pointerDown(buttons[index]);
      fireEvent.pointerUp(buttons[index]);
      fireEvent.click(buttons[index]);
      expect(getByRole('tooltip').textContent).toBe(`Read ${label}`);
    }
    fireEvent.click(getByRole('tooltip'));
    fireEvent.blur(buttons[index]);
  }
  expect(onToggle).not.toHaveBeenCalled();
});
