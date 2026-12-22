import { vi } from 'vitest';

// jsdom doesn't lay anything out, so it has no ResizeObserver, but Radix's switches and popovers
// need one to render.
globalThis.ResizeObserver ??= class {
  observe = vi.fn();
  unobserve = vi.fn();
  disconnect = vi.fn();
};
