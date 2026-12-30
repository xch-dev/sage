import { t } from '@lingui/core/macro';
import { platform } from '@tauri-apps/plugin-os';
import { AnimatePresence, motion } from 'framer-motion';
import { ChevronLeft } from 'lucide-react';
import { PropsWithChildren, ReactNode } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { Button } from './ui/button';
import { MobileNavSheet } from '@/components/MobileNavSheet.tsx';

const headerPaginationVariants = {
  enter: { opacity: 1, x: 0 },
  exit: { opacity: 0, x: -20, transition: { duration: 0.15 } },
};

export default function Header(
  props: PropsWithChildren<{
    title: string | ReactNode;
    back?: () => void;
    mobileActionItems?: ReactNode;
    children?: ReactNode;
    paginationControls?: ReactNode;
    alwaysShowChildren?: boolean;
    /** Set to false on pages shown before a wallet is open, which have nowhere to navigate to. */
    menu?: boolean;
    style?: React.CSSProperties;
  }>,
) {
  const navigate = useNavigate();
  const location = useLocation();

  const hasBackButton = props.back || location.pathname.split('/').length > 2;
  const isMobile = platform() === 'ios' || platform() === 'android';

  return (
    <header
      className={`flex items-center gap-3 px-4 md:px-6 sticky top-0 z-10 pb-2 ${
        !isMobile ? 'pt-4' : 'pt-2'
      }`}
      role='banner'
      style={props.style}
    >
      {hasBackButton ? (
        <Button
          variant='ghost'
          size='icon'
          onClick={() => (props.back ? props.back() : navigate(-1))}
          className='-ml-2 shrink-0'
          aria-label={t`Back`}
        >
          <ChevronLeft className='h-5 w-5' aria-hidden='true' />
        </Button>
      ) : (
        props.menu !== false && <MobileNavSheet />
      )}
      <div className='flex min-h-9 min-w-0 flex-1 items-center justify-between gap-4'>
        <div className='flex min-w-0 items-center gap-4'>
          <h1 className='text-xl font-bold tracking-tight md:text-3xl font-heading truncate'>
            {props.title}
          </h1>
          <AnimatePresence mode='wait'>
            {props.paginationControls && (
              <motion.div
                initial={{ opacity: 0, x: -20 }}
                animate={headerPaginationVariants.enter}
                exit={headerPaginationVariants.exit}
                className='ml-4'
              >
                {props.paginationControls}
              </motion.div>
            )}
          </AnimatePresence>
        </div>
        <div className='flex shrink-0 items-center gap-2'>
          <div className={props.alwaysShowChildren ? '' : 'hidden md:block'}>
            {props.children}
          </div>
          {props.mobileActionItems && isMobile && props.mobileActionItems}
        </div>
      </div>
    </header>
  );
}
