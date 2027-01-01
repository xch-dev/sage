// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AppModalShell } from './AppModalShell';

vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'macos' }));

/** jsdom lays nothing out, so this is how tall the content and its box are. */
const layout = { scrollHeight: 0, clientHeight: 0 };
let observed: Element[] = [];
let resized = () => {};

beforeEach(() => {
  observed = [];
  vi.stubGlobal(
    'ResizeObserver',
    class {
      constructor(callback: () => void) {
        resized = callback;
      }
      observe(element: Element) {
        observed.push(element);
      }
      disconnect() {}
    },
  );
  Object.assign(layout, { scrollHeight: 500, clientHeight: 200 });
  for (const side of ['scrollHeight', 'clientHeight'] as const) {
    vi.spyOn(HTMLElement.prototype, side, 'get').mockImplementation(
      () => layout[side],
    );
  }
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function show(requireScrollEnd: boolean) {
  const onChange = vi.fn();
  const view = render(
    <AppModalShell
      title='Review'
      appName='App'
      footer={<div />}
      requireScrollEnd={requireScrollEnd}
      onScrollEndChange={onChange}
    >
      <p>Content</p>
    </AppModalShell>,
  );
  const body = view.getByRole('main', { name: 'Review' });
  const cueShown = () =>
    view
      .getByText(/Scroll for more/)
      .parentElement?.classList.contains('opacity-100');
  return { ...view, body, cueShown, onChange };
}

it('shows the cue until the content is scrolled to its end', () => {
  const { body, cueShown, onChange } = show(true);
  expect(body.tabIndex).toBe(0);
  expect(cueShown()).toBe(true);
  expect(onChange).toHaveBeenLastCalledWith(false);

  body.scrollTop = 300;
  fireEvent.scroll(body);
  expect(cueShown()).toBe(false);
  expect(onChange).toHaveBeenLastCalledWith(true);
});

it('measures again when the window or the content changes size', () => {
  const { body, cueShown, getByText, onChange } = show(true);
  expect(observed).toEqual([body, getByText('Content')]);

  layout.clientHeight = 500;
  act(() => resized());
  expect(cueShown()).toBe(false);
  expect(onChange).toHaveBeenLastCalledWith(true);
});

it("asks for nothing when scrolling isn't required", () => {
  const { body, cueShown, onChange } = show(false);
  expect(body.hasAttribute('tabindex')).toBe(false);
  expect(cueShown()).toBe(false);
  expect(onChange).toHaveBeenLastCalledWith(true);
});
