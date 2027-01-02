// @vitest-environment jsdom

import { loadBackgroundVideo } from '@/lib/backgroundVideo';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useBackgroundVideo } from './useBackgroundVideo';

vi.mock('@/lib/backgroundVideo', () => ({ loadBackgroundVideo: vi.fn() }));

const GIF = 'https://example.com/wizard.gif';
const render = (url: string | undefined, isActive: boolean) =>
  renderHook((props) => useBackgroundVideo(props.url, props.isActive), {
    initialProps: { url, isActive },
  });

beforeEach(() => {
  let count = 0;
  URL.createObjectURL = vi.fn(() => `blob:${++count}`);
  URL.revokeObjectURL = vi.fn();
  vi.mocked(loadBackgroundVideo).mockResolvedValue(new Blob(['video']));
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

it('keeps one video while the user comes and goes, and frees it after', async () => {
  const { result, rerender, unmount } = render(GIF, true);
  await waitFor(() => expect(result.current).toBe('blob:1'));

  rerender({ url: GIF, isActive: false });
  rerender({ url: GIF, isActive: true });
  expect(result.current).toBe('blob:1');
  expect(loadBackgroundVideo).toHaveBeenCalledOnce();

  unmount();
  expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:1');
});

it('stops converting when the user leaves, and starts again when they return', async () => {
  let finish!: (video: Blob) => void;
  vi.mocked(loadBackgroundVideo).mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve;
    }),
  );
  const { result, rerender } = render(GIF, true);
  rerender({ url: GIF, isActive: false });
  expect(vi.mocked(loadBackgroundVideo).mock.calls[0][1].aborted).toBe(true);

  await act(async () => finish(new Blob(['late'])));
  expect(result.current).toBeUndefined();

  rerender({ url: GIF, isActive: true });
  await waitFor(() => expect(result.current).toBe('blob:1'));
});

it('never shows one theme the video of another', async () => {
  const { result, rerender } = render(GIF, true);
  await waitFor(() => expect(result.current).toBe('blob:1'));

  rerender({ url: 'https://example.com/other.gif', isActive: true });
  expect(result.current).toBeUndefined();
  await waitFor(() => expect(result.current).toBe('blob:2'));
  expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:1');
});
