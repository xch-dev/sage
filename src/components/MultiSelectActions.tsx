import { commands, NftRecord, TransactionResponse } from '@/bindings';
import { CustomError } from '@/contexts/ErrorContext';
import { useWallet } from '@/contexts/WalletContext';
import { toCustomError } from '@/lib/errors';
import { feeParams } from '@/lib/fees';
import { withHandleConfirmation } from '@/lib/handles';
import { useErrors } from '@/hooks/useErrors';
import useOfferStateWithDefault from '@/hooks/useOfferStateWithDefault';
import { offersEnabled } from '@/lib/features';
import { useWalletState } from '@/state';
import { plural, t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import {
  Flame,
  HandCoins,
  RefreshCcw,
  SendIcon,
  UserRoundPlus,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { toast } from 'react-toastify';
import { useIsMounted } from 'usehooks-ts';
import { AssignNftDialog } from './AssignNftDialog';
import ConfirmationDialog from './ConfirmationDialog';
import { NftConfirmation } from './confirmations/NftConfirmation';
import { FeeOnlyDialog } from './FeeOnlyDialog';
import { MultiSelectActionBar } from './MultiSelectActionBar';
import { TransferDialog } from './TransferDialog';
import { DropdownMenuItem, DropdownMenuSeparator } from './ui/dropdown-menu';

export interface MultiSelectActionsProps {
  selected: string[];
  nfts?: NftRecord[];
  thumbnails?: Record<string, string | null>;
  onConfirm: () => void;
  onRedownloadRequested: (requested: ReadonlySet<string>) => void;
  onSelectAll?: () => void;
  onClearSelection?: () => void;
}

export function MultiSelectActions({
  selected,
  nfts: propNfts,
  thumbnails: propThumbnails,
  onConfirm,
  onRedownloadRequested,
  onSelectAll,
  onClearSelection,
}: MultiSelectActionsProps) {
  const walletState = useWalletState();
  const { isTransactionDisabled } = useWallet();
  const [offerState, setOfferState] = useOfferStateWithDefault();

  const { addError } = useErrors();
  const navigate = useNavigate();
  const isMounted = useIsMounted();

  const [isRedownloading, setIsRedownloading] = useState(false);
  const [transferOpen, setTransferOpen] = useState(false);
  const [assignOpen, setAssignOpen] = useState(false);
  const [burnOpen, setBurnOpen] = useState(false);
  const [isBurning, setIsBurning] = useState(false);
  const [isTransferring, setIsTransferring] = useState(false);
  const [isEditingProfile, setIsEditingProfile] = useState(false);
  const [transferAddress, setTransferAddress] = useState('');
  const [assignedProfileId, setAssignedProfileId] = useState<string | null>(
    null,
  );
  const [response, setResponse] = useState<TransactionResponse | null>(null);

  // State for fetched NFT data when props aren't provided
  const [fetchedNfts, setFetchedNfts] = useState<NftRecord[]>([]);
  const [fetchedThumbnails, setFetchedThumbnails] = useState<
    Record<string, string | null>
  >({});

  // Use prop values if provided, otherwise use fetched values
  const nfts = propNfts?.length ? propNfts : fetchedNfts;
  const thumbnails = Object.keys(propThumbnails || {}).length
    ? propThumbnails || {}
    : fetchedThumbnails;

  const selectedCount = selected.length;
  const disableTransactions = isTransactionDisabled || isRedownloading;

  const redownload = async () => {
    setIsRedownloading(true);
    const requested = new Set<string>();
    let firstError: CustomError | undefined;

    // Each request writes to the wallet database. Selections can span many pages.
    for (const id of selected) {
      try {
        await commands.redownloadNft({ nft_id: id });
        requested.add(id);
      } catch (error) {
        firstError ??= toCustomError(error);
      }
      if (!isMounted()) return;
    }

    setIsRedownloading(false);
    if (requested.size) onRedownloadRequested(requested);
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

  // Fetch NFT records if not provided as props
  useEffect(() => {
    // Skip if we already have NFT records from props or if there are no selected NFTs
    if ((propNfts && propNfts.length > 0) || selected.length === 0) return;

    const fetchNftRecords = async () => {
      try {
        const records: NftRecord[] = [];
        for (const nftId of selected) {
          const response = await commands.getNft({ nft_id: nftId });
          if (response.nft) {
            records.push(response.nft);
          }
        }
        setFetchedNfts(records);
      } catch (error: unknown) {
        addError(error as CustomError);
      }
    };

    fetchNftRecords();
  }, [selected, propNfts, addError]);

  // Fetch NFT data if not provided as props
  useEffect(() => {
    // Skip if we already have NFT data from props or if there are no NFT records
    if (
      (propThumbnails && Object.keys(propThumbnails).length > 0) ||
      (fetchedNfts.length === 0 && (!propNfts || propNfts.length === 0))
    )
      return;

    const nftsToFetch = propNfts?.length ? propNfts : fetchedNfts;

    const fetchNftData = async () => {
      try {
        const data: Record<string, string | null> = {};
        for (const nft of nftsToFetch) {
          const response = await commands.getNftThumbnail({
            nft_id: nft.launcher_id,
          });
          data[nft.launcher_id] = response.thumbnail;
        }
        setFetchedThumbnails(data);
      } catch (error: unknown) {
        addError(error as CustomError);
      }
    };

    fetchNftData();
  }, [fetchedNfts, propNfts, propThumbnails, addError]);

  const onTransferSubmit = (address: string, fee: string) => {
    setIsTransferring(true);
    setTransferAddress(address);
    withHandleConfirmation(async (confirmed_handles) =>
      commands.transferNfts({
        nft_ids: selected,
        address,
        ...(await feeParams(fee, walletState.sync.unit.precision)),
        confirmed_handles,
      }),
    )
      .then(setResponse)
      .catch((err: unknown) => {
        setIsTransferring(false);
        addError(err as CustomError);
      })
      .finally(() => setTransferOpen(false));
  };

  const onAssignSubmit = (profile: string | null, fee: string) => {
    setIsEditingProfile(true);
    setAssignedProfileId(profile);
    feeParams(fee, walletState.sync.unit.precision)
      .then((fees) =>
        commands.assignNftsToDid({
          nft_ids: selected,
          did_id: profile,
          ...fees,
        }),
      )
      .then(setResponse)
      .catch((err: unknown) => {
        setIsEditingProfile(false);
        addError(err as CustomError);
      })
      .finally(() => setAssignOpen(false));
  };

  const onBurnSubmit = (fee: string) => {
    setIsBurning(true);
    feeParams(fee, walletState.sync.unit.precision)
      .then((fees) =>
        commands.transferNfts({
          nft_ids: selected,
          address: walletState.sync.burn_address,
          ...fees,
        }),
      )
      .then(setResponse)
      .catch((err: unknown) => {
        setIsBurning(false);
        addError(err as CustomError);
      })
      .finally(() => setBurnOpen(false));
  };

  return (
    <>
      <MultiSelectActionBar
        selectedCount={selectedCount}
        regionAriaLabel={t`Selected NFTs actions`}
        actionsAriaLabel={t`Actions for ${selectedCount} selected NFTs`}
        selectAllAriaLabel={t`Select all NFTs on this page`}
        onSelectAll={onSelectAll}
        onClearSelection={onClearSelection}
      >
        <DropdownMenuItem
          className='cursor-pointer'
          disabled={disableTransactions}
          onClick={(e) => {
            e.stopPropagation();
            setTransferOpen(true);
          }}
          aria-label={t`Transfer ${selectedCount} selected NFTs`}
        >
          <SendIcon className='mr-2 h-4 w-4' aria-hidden='true' />
          <span>
            <Trans>Transfer</Trans>
          </span>
        </DropdownMenuItem>

        <DropdownMenuItem
          className='cursor-pointer'
          disabled={disableTransactions}
          onClick={(e) => {
            e.stopPropagation();
            setAssignOpen(true);
          }}
          aria-label={t`Edit profile for ${selectedCount} selected NFTs`}
        >
          <UserRoundPlus className='mr-2 h-4 w-4' aria-hidden='true' />
          <span>
            <Trans>Edit Profile</Trans>
          </span>
        </DropdownMenuItem>

        <DropdownMenuItem
          className='cursor-pointer'
          disabled={disableTransactions}
          onClick={(e) => {
            e.stopPropagation();
            setBurnOpen(true);
          }}
          aria-label={t`Burn ${selectedCount} selected NFTs`}
        >
          <Flame className='mr-2 h-4 w-4' aria-hidden='true' />
          <span>
            <Trans>Burn</Trans>
          </span>
        </DropdownMenuItem>

        {offersEnabled && (
          <>
            <DropdownMenuSeparator />

            <DropdownMenuItem
              className='cursor-pointer'
              disabled={disableTransactions}
              onClick={(e) => {
                e.stopPropagation();

                const newNfts = [...offerState.offered.nfts];
                let addedCount = 0;

                for (const item of selected) {
                  if (newNfts.includes(item)) {
                    continue;
                  }

                  newNfts.push(item);
                  addedCount++;
                }

                setOfferState({
                  offered: {
                    ...offerState.offered,
                    nfts: newNfts,
                  },
                });

                const nfts = addedCount === 1 ? t`NFT` : t`NFTs`;
                const message =
                  addedCount > 0
                    ? t`Added ${addedCount} ${nfts} to offer`
                    : t`Selected NFTs are already in the offer`;
                toast.success(message, {
                  onClick: () => navigate('/offers/make'),
                });

                onConfirm();
              }}
              aria-label={t`Add ${selectedCount} selected NFTs to offer`}
            >
              <HandCoins className='mr-2 h-4 w-4' aria-hidden='true' />
              <span>
                <Trans>Add to Offer</Trans>
              </span>
            </DropdownMenuItem>
          </>
        )}

        <DropdownMenuSeparator />
        <DropdownMenuItem
          className='cursor-pointer'
          disabled={isRedownloading || selectedCount === 0}
          onSelect={(event) => {
            event.preventDefault();
            redownload();
          }}
          aria-label={
            isRedownloading
              ? t`Requesting redownload…`
              : plural(selectedCount, {
                  one: 'Redownload # selected NFT',
                  other: 'Redownload # selected NFTs',
                })
          }
        >
          <RefreshCcw className='mr-2 h-4 w-4' aria-hidden='true' />
          {isRedownloading ? (
            <Trans>Requesting…</Trans>
          ) : (
            <Trans>Redownload</Trans>
          )}
        </DropdownMenuItem>
      </MultiSelectActionBar>

      <TransferDialog
        title={t`Bulk Transfer NFTs`}
        open={transferOpen}
        setOpen={setTransferOpen}
        onSubmit={onTransferSubmit}
        aria-describedby='bulk-transfer-description'
      >
        <p id='bulk-transfer-description'>
          <Trans>
            This will bulk transfer {selectedCount} NFTs to another wallet. Are
            you sure you want to proceed?
          </Trans>
        </p>
      </TransferDialog>
      <AssignNftDialog
        title={t`Edit Profile`}
        open={assignOpen}
        setOpen={setAssignOpen}
        onSubmit={onAssignSubmit}
        aria-describedby='bulk-assign-description'
      >
        <p id='bulk-assign-description'>
          <Trans>This will bulk assign the NFTs to the selected profile.</Trans>
        </p>
      </AssignNftDialog>
      <FeeOnlyDialog
        title={t`Bulk Burn NFTs`}
        open={burnOpen}
        setOpen={setBurnOpen}
        onSubmit={onBurnSubmit}
        submitButtonLabel={t`Burn`}
        aria-describedby='bulk-burn-description'
      >
        <p id='bulk-burn-description'>
          <Trans>
            This will bulk burn {selectedCount} NFTs. This cannot be undone. Are
            you sure you want to proceed?
          </Trans>
        </p>
      </FeeOnlyDialog>
      <ConfirmationDialog
        response={response}
        showRecipientDetails={false}
        close={() => {
          setResponse(null);
          setIsBurning(false);
          setIsTransferring(false);
          setIsEditingProfile(false);
          onConfirm();
        }}
        additionalData={
          isBurning && response && nfts.length > 0
            ? {
                title: t`Burn NFT`,
                content: (
                  <NftConfirmation
                    type='burn'
                    nfts={nfts}
                    thumbnails={thumbnails}
                  />
                ),
              }
            : isTransferring && response && nfts.length > 0
              ? {
                  title: t`Transfer NFT`,
                  content: (
                    <NftConfirmation
                      type='transfer'
                      nfts={nfts}
                      thumbnails={thumbnails}
                      address={transferAddress}
                    />
                  ),
                }
              : isEditingProfile && response && nfts.length > 0
                ? {
                    title: t`Edit NFT Profile`,
                    content: (
                      <NftConfirmation
                        type='edit'
                        nfts={nfts}
                        thumbnails={thumbnails}
                        profileId={assignedProfileId}
                      />
                    ),
                  }
                : undefined
        }
      />
    </>
  );
}
