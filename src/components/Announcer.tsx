import { useEffect } from 'react';
import { create } from 'zustand';

const ANNOUNCEMENT_MS = 2000;

const useAnnouncement = create<{ id: number; text: string }>(() => ({
  id: 0,
  text: '',
}));

/** Has screen readers say something that only changes how a control looks, such as "Copied". */
export function announce(text: string) {
  useAnnouncement.setState(({ id }) => ({ id: id + 1, text }));
}

/**
 * Where `announce` puts its text. There's one for the whole app, since hidden text next to a control
 * can take up space or make the page scroll.
 */
export function Announcer() {
  const { id, text } = useAnnouncement();

  useEffect(() => {
    if (!text) return;
    const timer = setTimeout(
      () => useAnnouncement.setState({ text: '' }),
      ANNOUNCEMENT_MS,
    );
    return () => clearTimeout(timer);
  }, [id, text]);

  return (
    <div className='fixed top-0 left-0'>
      <div className='sr-only' aria-live='polite'>
        {/* New for each announcement, so the same text is said again. */}
        <span key={id}>{text}</span>
      </div>
    </div>
  );
}
