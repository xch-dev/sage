import { useAnimatedBackgrounds } from '@/hooks/useAnimatedBackgrounds';
import { useBackgroundImage } from '@/hooks/useBackgroundImage';
import { useWindowActive } from '@/hooks/useWindowActive';
import { useTheme } from 'theme-o-rama';

/**
 * Draws the theme's background image behind the app. An animated one costs a full repaint for
 * every frame, so it only moves while the user is in Sage.
 */
export function ThemeBackground() {
  const { currentTheme } = useTheme();
  const url = currentTheme?.backgroundImage;
  const image = useBackgroundImage(url);
  const { animatedBackgrounds } = useAnimatedBackgrounds();
  const isWindowActive = useWindowActive();

  if (!url) return null;

  const isPlaying = animatedBackgrounds && isWindowActive;
  // Until the image has been inspected, don't risk showing motion to someone who turned it off.
  const shown = isPlaying
    ? url
    : (image?.still ?? (animatedBackgrounds ? url : undefined));

  return (
    <div
      className='theme-background'
      aria-hidden='true'
      style={{
        backgroundImage: shown && `url("${shown}")`,
        backgroundSize: currentTheme.backgroundSize || 'cover',
        backgroundPosition: currentTheme.backgroundPosition || 'center',
        backgroundRepeat: currentTheme.backgroundRepeat || 'no-repeat',
      }}
    />
  );
}
