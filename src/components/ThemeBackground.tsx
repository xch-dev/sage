import { useAnimatedBackgrounds } from '@/hooks/useAnimatedBackgrounds';
import { useBackgroundImage } from '@/hooks/useBackgroundImage';
import { useBackgroundVideo } from '@/hooks/useBackgroundVideo';
import { useWindowActive } from '@/hooks/useWindowActive';
import { CSSProperties, useEffect, useRef } from 'react';
import { useTheme } from 'theme-o-rama';

/**
 * Draws the theme's background image behind the app. An animated one costs a full repaint for
 * every frame, so it only moves while the user is in Sage, and plays as a video where it can.
 */
export function ThemeBackground() {
  const { currentTheme } = useTheme();
  const url = currentTheme?.backgroundImage;
  const size = currentTheme?.backgroundSize || 'cover';
  const position = currentTheme?.backgroundPosition || 'center';
  const image = useBackgroundImage(url);
  const { animatedBackgrounds } = useAnimatedBackgrounds();
  const isWindowActive = useWindowActive();

  // A video can't be tiled or given an exact size the way an image can.
  const canBeVideo =
    animatedBackgrounds &&
    image?.animated === true &&
    (size === 'cover' || size === 'contain');
  const video = useBackgroundVideo(
    canBeVideo ? url : undefined,
    isWindowActive,
  );

  if (!url) return null;

  const isImagePlaying = animatedBackgrounds && isWindowActive && !video;
  // Until the image has been inspected, don't risk showing motion to someone who turned it off.
  const shown = isImagePlaying
    ? url
    : (image?.still ?? (animatedBackgrounds ? url : undefined));

  return (
    <div
      className='theme-background'
      aria-hidden='true'
      style={{
        backgroundImage: shown && `url("${shown}")`,
        backgroundSize: size,
        backgroundPosition: position,
        backgroundRepeat: currentTheme.backgroundRepeat || 'no-repeat',
      }}
    >
      {video && (
        <BackgroundVideo
          src={video}
          isPlaying={isWindowActive}
          style={{
            objectFit: size as CSSProperties['objectFit'],
            objectPosition: position,
          }}
        />
      )}
    </div>
  );
}

interface BackgroundVideoProps {
  src: string;
  isPlaying: boolean;
  style: CSSProperties;
}

function BackgroundVideo({ src, isPlaying, style }: BackgroundVideoProps) {
  const ref = useRef<HTMLVideoElement>(null);

  useEffect(() => {
    if (isPlaying) {
      // Rejects if it's paused again before it starts.
      ref.current?.play().catch(() => undefined);
    } else {
      ref.current?.pause();
    }
  }, [src, isPlaying]);

  return (
    <video
      ref={ref}
      className='h-full w-full'
      src={src}
      style={style}
      muted
      loop
      playsInline
    />
  );
}
