import { beforeEach, expect, it, vi } from 'vitest';
import { commands } from '@/bindings';
import { openAppUpdate } from './openAppUpdate';

vi.mock('@/bindings', () => ({
  commands: {
    appsStartSystemApp: vi.fn(),
    appsApplyAppUpdate: vi.fn(),
  },
}));

beforeEach(() => vi.clearAllMocks());

it('always opens the review dialog when the user clicks Review update', async () => {
  await openAppUpdate('app', { kind: 'requiresReview', manifestHash: 'hash' });
  expect(commands.appsStartSystemApp).toHaveBeenCalledWith({
    kind: 'appUpdate',
    mode: 'reviewUpdate',
    appId: 'app',
  });
  expect(commands.appsApplyAppUpdate).not.toHaveBeenCalled();
});

it('applies ready updates using the displayed manifest hash', async () => {
  await openAppUpdate('app', { kind: 'readyToApply', manifestHash: 'hash' });
  expect(commands.appsApplyAppUpdate).toHaveBeenCalledWith('app', 'hash');
  expect(commands.appsStartSystemApp).not.toHaveBeenCalled();
});
