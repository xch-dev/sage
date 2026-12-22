import { AddWalletChoices } from '@/components/AddWalletChoices';
import Header from '@/components/Header';
import { Column } from '@/components/PageLayout';
import SafeAreaView from '@/components/SafeAreaView';
import { WalletCard } from '@/components/WalletCard';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { useUpdates } from '@/contexts/UpdateContext';
import { useErrors } from '@/hooks/useErrors';
import { useKeys } from '@/hooks/useKeys';
import {
  closestCenter,
  DndContext,
  DragEndEvent,
  DragOverlay,
  DragStartEvent,
  MouseSensor,
  TouchSensor,
  UniqueIdentifier,
  useSensor,
  useSensors,
} from '@dnd-kit/core';
import {
  arrayMove,
  rectSortingStrategy,
  SortableContext,
} from '@dnd-kit/sortable';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { CircleArrowUp, CogIcon, Plus } from 'lucide-react';
import type { MouseEvent, TouchEvent } from 'react';
import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { commands, WalletInfo } from '../bindings';
import Container from '../components/Container';

export default function Login() {
  const navigate = useNavigate();
  const { update, openRelease } = useUpdates();
  const updateVersion = update?.version ?? '';
  const { addError } = useErrors();
  const [wallets, setWallets] = useState<WalletInfo[] | null>(null);
  const keychain = useKeys();

  // Unknown until the keychain loads, so cards don't show hot wallets as cold.
  const keyFor = (fingerprint: number) =>
    keychain === null ? undefined : (keychain.get(fingerprint) ?? null);

  useEffect(() => {
    commands
      .getWallets({})
      .then((data) => setWallets(data.wallets))
      .catch(addError);
  }, [addError]);

  useEffect(() => {
    commands
      .getWallet({})
      .then((data) => {
        if (data.wallet !== null) {
          navigate('/wallet');
        }
      })
      .catch((error) => {
        addError(error);
      });
  }, [navigate, addError]);

  const [activeId, setActiveId] = useState<UniqueIdentifier | null>(null);

  const mouseSensor = useSensor(MouseSensor, {
    activationConstraint: {
      distance: 10,
    },
  });
  const touchSensor = useSensor(TouchSensor, {
    activationConstraint: {
      delay: 250,
      tolerance: 5,
    },
  });
  const sensors = useSensors(mouseSensor, touchSensor);

  function handleDragStart(event: DragStartEvent) {
    const { active } = event;

    setActiveId(active.id);
  }

  function handleDragEnd(event: DragEndEvent) {
    const { active, over } = event;

    setActiveId(null);

    if (!wallets || !over || active.id === over.id) return;

    const oldIndex = wallets.findIndex(
      (wallet) => wallet.fingerprint === active.id,
    );
    const newIndex = wallets.findIndex(
      (wallet) => wallet.fingerprint === over.id,
    );

    if (oldIndex === newIndex || oldIndex === -1 || newIndex === -1) return;

    setWallets(arrayMove(wallets, oldIndex, newIndex));

    commands.moveKey(active.id as number, newIndex).catch(addError);
  }

  const activeWallet = wallets?.find(
    (wallet) => wallet.fingerprint === activeId,
  );

  if (wallets?.length === 0) return <Welcome />;

  return (
    <SafeAreaView>
      <Header title={<Trans>Wallets</Trans>} menu={false} alwaysShowChildren>
        <div className='flex items-center gap-2'>
          {update && (
            <Button
              variant='outline'
              onClick={openRelease}
              aria-label={t`Update Available`}
              title={t`Sage ${updateVersion} is available. Open its release page to download it.`}
            >
              <CircleArrowUp
                className='h-4 w-4 text-primary sm:mr-2'
                aria-hidden='true'
              />
              <span className='hidden sm:inline'>
                <Trans>Update Available</Trans>
              </span>
            </Button>
          )}
          <Button
            variant='ghost'
            size='icon'
            aria-label={t`Settings`}
            onClick={() => navigate('/settings')}
          >
            <CogIcon className='h-5 w-5' aria-hidden='true' />
          </Button>
          <Button onClick={() => navigate('/add')}>
            <Plus className='mr-2 h-4 w-4' aria-hidden='true' />
            <Trans>Add wallet</Trans>
          </Button>
        </div>
      </Header>
      <Container>
        {wallets !== null ? (
          <DndContext
            sensors={sensors}
            collisionDetection={closestCenter}
            onDragStart={handleDragStart}
            onDragEnd={handleDragEnd}
          >
            <SortableContext
              items={wallets.map((wallet) => wallet.fingerprint)}
              strategy={rectSortingStrategy}
            >
              <div className='grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3'>
                {wallets.map((wallet) => (
                  <WalletCard
                    draggable
                    key={wallet.fingerprint}
                    info={wallet}
                    keyInfo={keyFor(wallet.fingerprint)}
                    wallets={wallets}
                    setWallets={setWallets}
                  />
                ))}
              </div>
            </SortableContext>
            <DragOverlay>
              {activeId && activeWallet && (
                <WalletCard
                  info={activeWallet}
                  keyInfo={keyFor(activeWallet.fingerprint)}
                  wallets={wallets}
                  setWallets={setWallets}
                />
              )}
            </DragOverlay>
          </DndContext>
        ) : (
          <SkeletonWalletList />
        )}
      </Container>
    </SafeAreaView>
  );
}

function SkeletonWalletList() {
  return (
    <div className='grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3'>
      {Array.from({ length: 3 }).map((_, i) => (
        // eslint-disable-next-line react/no-array-index-key
        <div key={i} className='w-full'>
          <Skeleton className='h-[78px] w-full' />
        </div>
      ))}
    </div>
  );
}

function Welcome() {
  const navigate = useNavigate();

  return (
    <SafeAreaView>
      <Container>
        <Column>
          <div className='space-y-3 py-6 text-center'>
            <h1 className='font-heading text-4xl font-bold tracking-tight'>
              <Trans>Sage Wallet</Trans>
            </h1>
            <p>
              <Trans>
                Create or import a local wallet on this device. No Sage account
                is required.
              </Trans>
            </p>
          </div>
          <AddWalletChoices />
          <div className='text-center'>
            <Button variant='ghost' onClick={() => navigate('/settings')}>
              <CogIcon className='mr-2 h-4 w-4' aria-hidden='true' />
              <Trans>Settings</Trans>
            </Button>
          </div>
        </Column>
      </Container>
    </SafeAreaView>
  );
}

const customHandleEvent = (element: HTMLElement | null) => {
  let cur = element;

  while (cur) {
    if (cur.dataset.noDnd) {
      return false;
    }
    cur = cur.parentElement;
  }

  return true;
};

MouseSensor.activators = [
  {
    eventName: 'onMouseDown',
    handler: ({ nativeEvent: event }: MouseEvent) =>
      customHandleEvent(event.target as HTMLElement),
  },
];

TouchSensor.activators = [
  {
    eventName: 'onTouchStart',
    handler: ({ nativeEvent: event }: TouchEvent) =>
      customHandleEvent(event.target as HTMLElement),
  },
];
