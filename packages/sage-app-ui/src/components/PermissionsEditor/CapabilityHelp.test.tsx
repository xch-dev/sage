// @vitest-environment jsdom
import { render } from '@testing-library/react';
import { expect, it } from 'vitest';
import { CapabilityHelp } from './CapabilityHelp';

it('describes each permission details button with its own help text', () => {
  const { getByRole } = render(
    <>
      <CapabilityHelp description='Read balances' />
      <CapabilityHelp description='Read saved labels' />
    </>,
  );

  for (const description of ['Read balances', 'Read saved labels']) {
    const button = getByRole('button', {
      name: 'Permission details',
      description,
    });
    expect(button.getAttribute('aria-describedby')).toBeTruthy();
  }
});
