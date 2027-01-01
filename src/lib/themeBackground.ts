import { isAnimatedImage } from './animatedImage';

export interface BackgroundImage {
  animated: boolean;
  /** A picture that never moves: the first frame, or the image itself if it isn't animated. */
  still: string;
}

const loading = new Map<string, Promise<BackgroundImage>>();
const loaded = new Map<string, BackgroundImage>();

/** Images that ship with Sage are only animated if their format says so. */
function isKnownStill(url: string): boolean {
  return !/^(https?|data|blob):/.test(url) && !/\.(gif|webp)$/.test(url);
}

export function getLoadedBackgroundImage(
  url: string,
): BackgroundImage | undefined {
  return isKnownStill(url) ? { animated: false, still: url } : loaded.get(url);
}

/**
 * Finds out whether a theme's background is animated, and takes a still from it if so. An image
 * that can't be read, such as one whose host doesn't allow it, is used as it is.
 */
export function loadBackgroundImage(url: string): Promise<BackgroundImage> {
  const known = getLoadedBackgroundImage(url);
  if (known) return Promise.resolve(known);

  let result = loading.get(url);

  if (!result) {
    result = inspect(url)
      .then((image) => {
        loaded.set(url, image);
        return image;
      })
      .catch((error) => {
        console.warn('Could not inspect the theme background:', error);
        return { animated: false, still: url };
      })
      .finally(() => loading.delete(url));
    loading.set(url, result);
  }

  return result;
}

async function inspect(url: string): Promise<BackgroundImage> {
  const response = await fetch(url);

  if (!response.ok) {
    throw new Error(`The server answered with status ${response.status}`);
  }

  const blob = await response.blob();

  if (!isAnimatedImage(new Uint8Array(await blob.arrayBuffer()))) {
    return { animated: false, still: url };
  }

  return { animated: true, still: URL.createObjectURL(await firstFrame(blob)) };
}

async function firstFrame(blob: Blob): Promise<Blob> {
  const frame = await createImageBitmap(blob);

  try {
    const canvas = document.createElement('canvas');
    canvas.width = frame.width;
    canvas.height = frame.height;
    canvas.getContext('2d')?.drawImage(frame, 0, 0);

    return await new Promise((resolve, reject) => {
      canvas.toBlob(
        (still) =>
          still ? resolve(still) : reject(new Error('Could not save a frame')),
        'image/webp',
        0.9,
      );
    });
  } finally {
    frame.close();
  }
}
