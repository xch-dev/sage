import { commands } from '@/bindings';
import { Banner } from '@/components/Banner';
import Container from '@/components/Container';
import Header from '@/components/Header';
import {
  MultiSelectActions,
  type NftPreview,
} from '@/components/MultiSelectActions';
import { NftCardList } from '@/components/NftCardList';
import { NftOptions } from '@/components/NftOptions';
import { NftPageTitle } from '@/components/NftPageTitle';
import { Pagination } from '@/components/Pagination';
import { ReceiveAddress } from '@/components/ReceiveAddress';
import { ReadOnlyButton } from '@/components/ReadOnlyButton';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { CustomError } from '@/contexts/ErrorContext';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { useIntersectionObserver } from '@/hooks/useIntersectionObserver';
import { useMultiSelect } from '@/hooks/useMultiSelect';
import { useNftData } from '@/hooks/useNftData';
import { NftGroupMode, useNftParams } from '@/hooks/useNftParams';
import { toCustomError } from '@/lib/errors';
import { exportNfts } from '@/lib/exportNfts';
import { plural, t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { ImageIcon, ImagePlusIcon, LoaderCircleIcon } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import { toast } from 'react-toastify';
import { useIsMounted } from 'usehooks-ts';

export function NftList() {
  const { wallet } = useWallet();
  return <NftGallery key={`${wallet?.fingerprint}:${wallet?.network_id}`} />;
}

function NftGallery() {
  const navigate = useNavigate();
  const {
    collection_id: collectionId,
    owner_did: ownerDid,
    minter_did: minterDid,
  } = useParams();
  const [params, setParams] = useNftParams();
  const { pageSize, sort, group, showHidden, query } = params;
  const {
    multiSelect,
    setMultiSelect,
    selected,
    setSelected,
    selectAll,
    clear,
  } = useMultiSelect([collectionId, ownerDid, minterDid, group]);
  const { addError } = useErrors();
  const { wallet } = useWallet();
  const isMounted = useIsMounted();
  // The submitted preview outlives the selection, including leaving multi-select.
  const [submitted, setSubmitted] = useState<{
    preview: NftPreview;
    selection: string[];
  } | null>(null);
  const [redownloadCount, setRedownloadCount] = useState(0);
  const [galleryNetwork, setGalleryNetwork] = useState<string>();
  const stillSelected = useRef<Set<string> | null>(null);
  const {
    nfts,
    collections,
    ownerDids,
    minterDids,
    owner,
    collection,
    isLoading,
    loaded,
    updateNfts,
    total,
  } = useNftData({
    pageSize,
    sort,
    group,
    showHidden,
    query,
    collectionId,
    ownerDid,
    minterDid,
    page: params.page,
  });

  // Groups list their own cards, so only a flat list of NFTs can be empty.
  const showEmpty =
    loaded &&
    nfts.length === 0 &&
    (!!collectionId ||
      !!ownerDid ||
      !!minterDid ||
      group === NftGroupMode.None);

  const optionsRef = useRef<HTMLDivElement>(null);
  const [isOptionsVisible, setIsOptionsVisible] = useState(true);

  useIntersectionObserver(optionsRef, ([entry]) => {
    setIsOptionsVisible(entry.isIntersecting);
  });

  // Network settings can change without refreshing WalletContext.
  useEffect(() => {
    let cancelled = false;
    commands
      .getWallet({})
      .then(({ wallet }) => {
        if (!cancelled) setGalleryNetwork(wallet?.network_id);
      })
      .catch((error) => {
        if (!cancelled) addError(toCustomError(error));
      });
    return () => {
      cancelled = true;
    };
  }, [addError]);

  useEffect(() => {
    // A deselected ID belongs to a new selection if it's checked again.
    if (!stillSelected.current) return;
    const current = new Set(selected);
    for (const id of stillSelected.current) {
      if (!current.has(id)) stillSelected.current.delete(id);
    }
  }, [selected]);

  // An RPC client can change the active wallet without closing this view.
  const checkGalleryWallet = async (): Promise<CustomError | null> => {
    const { wallet: current } = await commands.getWallet({});
    if (
      !wallet ||
      current?.fingerprint !== wallet.fingerprint ||
      current.network_id !== galleryNetwork
    ) {
      return {
        kind: 'wallet',
        reason: t`The active wallet or network changed.`,
      };
    }
    return null;
  };

  // The gallery owns the batch so clearing the selection won't interrupt it.
  const redownload = async () => {
    const selectedCount = selected.length;
    const originalSelection = new Set(selected);
    stillSelected.current = originalSelection;
    setRedownloadCount(selectedCount);
    const requested = new Set<string>();
    let firstError: CustomError | undefined;

    // Each request writes to the wallet database. Selections can span many pages.
    for (const id of selected) {
      try {
        const walletError = await checkGalleryWallet();
        if (!isMounted()) return;
        if (walletError) {
          firstError = walletError;
          break;
        }
        await commands.redownloadNft({ nft_id: id });
        requested.add(id);
      } catch (error) {
        if (!isMounted()) return;
        const failure = toCustomError(error);
        if (failure.kind === 'unauthorized') {
          firstError = { kind: 'wallet', reason: failure.reason };
          break;
        }
        firstError ??= failure;
      }
      if (!isMounted()) return;
    }

    setRedownloadCount(0);
    stillSelected.current = null;
    if (requested.size && originalSelection.size) {
      setSelected((current) => {
        const remaining = current.filter(
          (id) => !requested.has(id) || !originalSelection.has(id),
        );
        return current.length === remaining.length ? current : remaining;
      });
    }
    if (firstError) {
      const failed = selectedCount - requested.size;
      const reason = firstError.reason;
      addError({
        ...firstError,
        reason:
          selectedCount === 1
            ? t`Couldn't request an NFT redownload. ${reason}`
            : t`Couldn't queue ${failed} of ${selectedCount} NFTs for redownload. ${reason}`,
      });
    } else {
      toast.success(
        plural(selectedCount, {
          one: 'Redownload requested for # NFT',
          other: 'Redownload requested for # NFTs',
        }),
      );
    }
  };

  const canLoadMore = useCallback(() => {
    // If we're grouping by collection, or filtering by collection,owner,
    // or minter, use the total number of nfts in the current page
    // otherwise use the appropriate grouping list length
    if (collectionId || ownerDid || minterDid || group === NftGroupMode.None) {
      return nfts.length === pageSize;
    } else if (group === NftGroupMode.Collection) {
      return collections.length === pageSize;
    } else if (group === NftGroupMode.OwnerDid) {
      return ownerDids.length === pageSize;
    } else if (group === NftGroupMode.MinterDid) {
      return minterDids.length === pageSize;
    }
    return false;
  }, [
    collectionId,
    ownerDid,
    minterDid,
    group,
    nfts.length,
    collections.length,
    ownerDids.length,
    minterDids.length,
    pageSize,
  ]);

  const renderPagination = useCallback(
    (compact = false) => (
      <Pagination
        page={params.page}
        total={total}
        pageSize={params.pageSize}
        onPageChange={(newPage) => setParams({ page: newPage })}
        onPageSizeChange={(newSize) =>
          setParams({ pageSize: newSize, page: 1 })
        }
        pageSizeOptions={[24, 48, 72, 96]}
        compact={compact}
        canLoadMore={canLoadMore()}
        isLoading={isLoading}
      />
    ),
    [params.page, params.pageSize, total, setParams, canLoadMore, isLoading],
  );

  return (
    <>
      <Header
        title={
          <NftPageTitle
            collectionId={collectionId}
            collection={collection}
            ownerDid={ownerDid}
            owner={owner}
            minterDid={minterDid}
            group={group}
          />
        }
        paginationControls={
          !isOptionsVisible ? renderPagination(true) : undefined
        }
      >
        <ReceiveAddress />
      </Header>

      {redownloadCount > 0 && (
        <Banner
          icon={
            <LoaderCircleIcon
              className='h-4 w-4 animate-spin'
              aria-hidden='true'
            />
          }
          message={plural(redownloadCount, {
            one: 'Requesting redownload for # NFT…',
            other: 'Requesting redownload for # NFTs…',
          })}
        />
      )}

      <Container>
        <ReadOnlyButton
          onClick={() => navigate('/nfts/mint')}
          aria-label={t`Create new NFT`}
        >
          <ImagePlusIcon className='h-4 w-4 mr-2' aria-hidden='true' />
          <Trans>Mint NFT</Trans>
        </ReadOnlyButton>

        <div ref={optionsRef}>
          <NftOptions
            params={params}
            setParams={setParams}
            multiSelect={multiSelect}
            setMultiSelect={setMultiSelect}
            className='mt-4'
            renderPagination={() => renderPagination(false)}
            aria-live='polite'
            onExport={() =>
              exportNfts({
                sort,
                group,
                showHidden,
                query,
                collectionId,
                ownerDid,
                minterDid,
              })
            }
          />
        </div>

        {showEmpty && (
          <Alert className='mt-4'>
            <ImageIcon className='h-4 w-4' />
            {query ? (
              <AlertTitle>
                <Trans>No NFTs match your search.</Trans>
              </AlertTitle>
            ) : (
              <>
                <AlertTitle>
                  <Trans>Mint an NFT?</Trans>
                </AlertTitle>
                <AlertDescription>
                  <Trans>
                    You do not currently have any NFTs. Would you like to mint
                    one?
                  </Trans>
                </AlertDescription>
              </>
            )}
          </Alert>
        )}

        <main aria-label={t`NFT Collection`}>
          <NftCardList
            collectionId={collectionId}
            ownerDid={ownerDid}
            minterDid={minterDid}
            group={group}
            nfts={nfts}
            collections={collections}
            ownerDids={ownerDids}
            minterDids={minterDids}
            updateNfts={updateNfts}
            page={params.page}
            multiSelect={multiSelect}
            selected={selected}
            bulkPreviewPending={submitted !== null}
            setSelected={setSelected}
            addError={addError}
            cardSize={params.cardSize}
          />
        </main>
      </Container>

      {(selected.length > 0 || submitted) && (
        <MultiSelectActions
          selected={selected}
          preview={submitted?.preview ?? null}
          galleryReady={!!galleryNetwork}
          checkGalleryWallet={checkGalleryWallet}
          setPreview={(preview) =>
            setSubmitted(preview && { preview, selection: selected })
          }
          onConfirm={() => {
            // useMultiSelect replaces the array on each selection change.
            if (!submitted || submitted.selection === selected)
              setMultiSelect(false);
          }}
          onRedownload={galleryNetwork ? redownload : undefined}
          isRedownloading={redownloadCount > 0}
          onSelectAll={() => selectAll(nfts.map((nft) => nft.launcher_id))}
          onClearSelection={clear}
          aria-label={t`Actions for selected NFTs`}
        />
      )}
    </>
  );
}
