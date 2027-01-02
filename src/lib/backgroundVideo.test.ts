// @vitest-environment jsdom

import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { fitVideo, loadBackgroundVideo } from './backgroundVideo';

const FRAMES = 5;
const FRAME_MS = 20;

let recordings = 0;
let saved: Map<string, Response>;
/** Called before each frame is drawn, with the number of the recording it's for. */
let onDecode: (recording: number, frameIndex: number) => void;

/** Lets time pass until the video is loaded, or couldn't be. */
async function load(url: string, signal = new AbortController().signal) {
  let isDone = false;
  const video = loadBackgroundVideo(url, signal);
  const done = () => (isDone = true);
  video.then(done, done);
  while (!isDone) await vi.advanceTimersByTimeAsync(5);
  return video;
}

const hitch = () => vi.advanceTimersByTime(200);

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'performance'] });
  recordings = 0;
  saved = new Map();
  onDecode = () => undefined;

  vi.stubGlobal(
    'ImageDecoder',
    class {
      completed = Promise.resolve();
      tracks = {
        ready: Promise.resolve(),
        selectedTrack: { frameCount: FRAMES },
      };
      async decode({ frameIndex }: { frameIndex: number }) {
        onDecode(recordings, frameIndex);
        return {
          image: {
            displayWidth: 2,
            displayHeight: 2,
            duration: FRAME_MS * 1000,
            close: () => undefined,
          },
        };
      }
      close = () => undefined;
    },
  );
  vi.stubGlobal(
    'MediaRecorder',
    class {
      static isTypeSupported = () => true;
      stream = { getTracks: () => [] };
      ondataavailable?: (event: { data: Blob }) => void;
      onstop?: () => void;
      start() {
        recordings++;
      }
      stop() {
        this.ondataavailable?.({ data: new Blob([`video ${recordings}`]) });
        this.onstop?.();
      }
    },
  );
  vi.stubGlobal('caches', {
    open: async () => ({
      match: async (url: string) => saved.get(url),
      keys: async () => [...saved.keys()],
      delete: async (url: string) => saved.delete(url),
      put: async (url: string, response: Response) => saved.set(url, response),
    }),
  });
  vi.stubGlobal('fetch', async () => new Response('image'));
  HTMLCanvasElement.prototype.captureStream = vi.fn();
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
    drawImage: () => undefined,
    getImageData: () => ({ data: [0, 0, 0, 255] }),
  } as unknown as RenderingContext);
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('saves a smooth recording', async () => {
  await load('https://example.com/smooth.gif');

  expect(recordings).toBe(1);
  expect([...saved.keys()]).toEqual(['https://example.com/smooth.gif']);
});

it('records again after a hitch', async () => {
  onDecode = (recording, frameIndex) => {
    if (recording === 1 && frameIndex === 3) hitch();
  };
  const video = await load('https://example.com/hitch.gif');

  expect(recordings).toBe(2);
  expect(video).not.toBeNull();
});

it('gives up on an image that never plays smoothly', async () => {
  onDecode = (_, frameIndex) => {
    if (frameIndex === 3) hitch();
  };
  const url = 'https://example.com/slow.gif';

  expect(await load(url)).toBeNull();
  expect(await load(url)).toBeNull();
  expect(recordings).toBe(5);
  expect(saved.size).toBe(0);
});

it('saves nothing if the user leaves during the last frame', async () => {
  const controller = new AbortController();
  onDecode = (recording, frameIndex) => {
    if (recording === 1 && frameIndex === FRAMES - 1) {
      setTimeout(() => controller.abort(), FRAME_MS * 1.5);
    }
  };

  await expect(
    load('https://example.com/left.gif', controller.signal),
  ).rejects.toThrow();
  expect(saved.size).toBe(0);
});

it.each([
  [1920, 1080, 1920, 1080],
  [3840, 2160, 1920, 1080],
  [1080, 2400, 864, 1920],
  [501, 333, 502, 334],
  [1, 1, 2, 2],
])('fits a %i x %i image into %i x %i', (width, height, w, h) => {
  expect(fitVideo(width, height)).toEqual({ width: w, height: h });
});
