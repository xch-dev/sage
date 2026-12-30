import { create } from 'zustand';

const ANNOUNCEMENT_MS = 2000;

const useAnnouncement = create<{ id: number; text: string }>(() => ({
  id: 0,
  text: '',
}));

let clearing: ReturnType<typeof setTimeout> | undefined;

/** Has screen readers say something that only changes how a control looks, such as "Copied". */
export function announce(text: string) {
  useAnnouncement.setState(({ id }) => ({ id: id + 1, text }));
  clearTimeout(clearing);
  clearing = setTimeout(
    () => useAnnouncement.setState({ text: '' }),
    ANNOUNCEMENT_MS,
  );
}

/**
 * Where `announce` puts its text. There's one for the whole app, since hidden text next to a control
 * can take up space or make the page scroll.
 */
export function Announcer() {
  const { id, text } = useAnnouncement();

  return (
    <div className='fixed top-0 left-0'>
      <div className='sr-only' aria-live='polite'>
        {/* New for each announcement, so the same text is said again. */}
        <span key={id}>{text}</span>
      </div>
    </div>
  );
}
