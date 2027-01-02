// Browsers decode an animated image on the CPU, at full size, for every frame they show. They hand
// video to the graphics card, so the same animation costs a fraction as much as an MP4.

const CACHE_NAME = 'theme-background-video';
const MIME_TYPE = 'video/mp4;codecs=avc1.640033';
const MAX_SIDE = 1920;
const MAX_SECONDS = 30;
const MAX_ATTEMPTS = 5;
// Hitches are common while Sage starts up, so give it time to settle.
const RETRY_MS = 3000;
// A frame this late is a visible hitch, which the video would then repeat forever.
const MAX_LATE_MS = 100;

/** Images that can't be converted, so that they aren't tried again on every return to Sage. */
const unconvertible = new Set<string>();

// Browsers show frames without a usable duration for this long.
const DEFAULT_FRAME_MS = 100;

/** Whether this webview can turn an image into a video. WebKit before 27.3 has no ImageDecoder. */
function canConvert(): boolean {
  return (
    typeof ImageDecoder !== 'undefined' &&
    typeof MediaRecorder !== 'undefined' &&
    MediaRecorder.isTypeSupported(MIME_TYPE) &&
    typeof caches !== 'undefined'
  );
}

/**
 * The animated image at `url` as a video, or null if it can't or shouldn't be one. The video is
 * kept, so an image is only converted the first time. Throws if it's aborted.
 */
export async function loadBackgroundVideo(
  url: string,
  signal: AbortSignal,
): Promise<Blob | null> {
  if (unconvertible.has(url) || !canConvert()) return null;

  const cache = await caches.open(CACHE_NAME);
  const saved = await cache.match(url);
  if (saved) return saved.blob();

  let video: Blob | null = null;

  try {
    const response = await fetch(url, { signal });
    if (!response.ok) return null;
    video = await convert(await response.blob(), signal);
  } catch (error) {
    signal.throwIfAborted();
    console.warn('Could not convert the theme background:', error);
  }

  if (!video) {
    unconvertible.add(url);
    return null;
  }

  // Only the theme in use needs its video.
  for (const old of await cache.keys()) await cache.delete(old);
  await cache.put(url, new Response(video));

  return video;
}

async function convert(image: Blob, signal: AbortSignal): Promise<Blob | null> {
  const decoder = new ImageDecoder({
    data: await image.arrayBuffer(),
    type: image.type,
  });

  try {
    // The frame count is only final once all of the data is read, and has no track before `ready`.
    await decoder.completed;
    await decoder.tracks.ready;
    const frameCount = decoder.tracks.selectedTrack?.frameCount ?? 0;
    const first = (await decoder.decode({ frameIndex: 0 })).image;
    const size = fitVideo(first.displayWidth, first.displayHeight);
    const canvas = document.createElement('canvas');
    canvas.width = size.width;
    canvas.height = size.height;
    const context = canvas.getContext('2d', { willReadFrequently: true });
    const seconds = (frameCount * frameMs(first)) / 1000;

    if (!context || frameCount < 2 || seconds > MAX_SECONDS) {
      first.close();
      return null;
    }

    context.drawImage(first, 0, 0, size.width, size.height);
    first.close();

    // Video has no transparency, so the theme's color would stop showing through.
    if (isTransparent(context, size)) return null;

    for (let attempt = 0; attempt < MAX_ATTEMPTS; attempt++) {
      const video = await record(decoder, frameCount, canvas, context, signal);
      if (video) return video;
      await wait(RETRY_MS, signal);
    }

    return null;
  } finally {
    decoder.close();
  }
}

/** Plays the image once onto the canvas while recording it. Null if it didn't play smoothly. */
async function record(
  decoder: ImageDecoder,
  frameCount: number,
  canvas: HTMLCanvasElement,
  context: CanvasRenderingContext2D,
  signal: AbortSignal,
): Promise<Blob | null> {
  const recorder = new MediaRecorder(canvas.captureStream(), {
    mimeType: MIME_TYPE,
    videoBitsPerSecond: 12_000_000,
  });
  const chunks: Blob[] = [];
  const stopped = new Promise<void>((resolve, reject) => {
    recorder.ondataavailable = (event) => chunks.push(event.data);
    recorder.onstop = () => resolve();
    recorder.onerror = () => reject(new Error('Recording failed'));
  });

  recorder.start(250);

  try {
    let nextFrameAt = performance.now();

    for (let frameIndex = 0; frameIndex < frameCount; frameIndex++) {
      const { image } = await decoder.decode({ frameIndex });

      try {
        if (!(await isOnTime(nextFrameAt, signal))) return null;
        context.drawImage(image, 0, 0, canvas.width, canvas.height);
        // Not counted from now: timers always run a little late, which would slow the video down.
        nextFrameAt += frameMs(image);
      } finally {
        image.close();
      }
    }

    if (!(await isOnTime(nextFrameAt, signal))) return null;
  } finally {
    recorder.stop();
    for (const track of recorder.stream.getTracks()) track.stop();
  }

  await stopped;
  const video = new Blob(chunks, { type: 'video/mp4' });
  return video.size > 0 ? video : null;
}

/** Waits until `time`, and returns whether that worked out. Throws if it's aborted by then. */
async function isOnTime(time: number, signal: AbortSignal): Promise<boolean> {
  await wait(Math.max(time - performance.now(), 0), signal);
  return performance.now() - time < MAX_LATE_MS;
}

async function wait(ms: number, signal: AbortSignal) {
  await new Promise((resolve) => setTimeout(resolve, ms));
  signal.throwIfAborted();
}

// Durations are in microseconds.
const frameMs = (frame: VideoFrame) =>
  frame.duration ? frame.duration / 1000 : DEFAULT_FRAME_MS;

/** H.264 needs even sides, and a background gains nothing from being larger than full HD. */
export function fitVideo(width: number, height: number) {
  const scale = Math.min(1, MAX_SIDE / Math.max(width, height));
  const even = (side: number) =>
    Math.max(2, 2 * Math.round((side * scale) / 2));
  return { width: even(width), height: even(height) };
}

function isTransparent(
  context: CanvasRenderingContext2D,
  { width, height }: { width: number; height: number },
): boolean {
  const { data } = context.getImageData(0, 0, width, height);
  for (let alpha = 3; alpha < data.length; alpha += 4) {
    if (data[alpha] < 255) return true;
  }
  return false;
}
