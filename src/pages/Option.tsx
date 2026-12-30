import { commands, events, OfferRecord, OptionRecord } from '@/bindings';
import { AddressItem } from '@/components/AddressItem';
import { AssetCoin } from '@/components/AssetCoin';
import Container from '@/components/Container';
import Header from '@/components/Header';
import { LabeledItem } from '@/components/LabeledItem';
import { RevocableWarning } from '@/components/RevocableWarning';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { useNetwork } from '@/hooks/useNetwork';
import spacescanLogo from '@/images/spacescan-logo-192.png';
import { offersEnabled } from '@/lib/features';
import { formatTimestamp } from '@/lib/utils';
import { offerStatusLabel } from '@/components/OfferStatusBadge';
import { spacescanCoinUrl } from '@/lib/urls';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { openUrl } from '@tauri-apps/plugin-opener';
import { AlertCircle, Calendar, Clock, FilePenLine } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';

export default function Option() {
  const { option_id: optionId } = useParams();
  const navigate = useNavigate();
  const { network, isTestnet } = useNetwork();
  const [option, setOption] = useState<OptionRecord | null>(null);
  const [offersForAsset, setOffersForAsset] = useState<OfferRecord[]>([]);

  const updateOption = useCallback(() => {
    commands
      .getOption({
        option_id: optionId ?? '',
      })
      .then((data) => {
        if (data.option) {
          setOption(data.option);
        } else {
          setOption(null);
        }
      })
      .catch((error) => {
        console.error('Failed to fetch option:', error);
        setOption(null);
      });
  }, [optionId]);

  useEffect(() => {
    updateOption();

    const unlisten = events.syncEvent.listen((data) => {
      switch (data.payload.type) {
        case 'coin_state':
        case 'puzzle_batch_synced':
          updateOption();
          break;
      }
    });

    return () => {
      unlisten.then((u) => u());
    };
  }, [updateOption]);

  // Check for local offers when option loads
  useEffect(() => {
    if (!offersEnabled) return;

    if (option?.launcher_id) {
      commands
        .getOffersForAsset({ asset_id: option.launcher_id })
        .then((response) => {
          setOffersForAsset(response.offers);
        })
        .catch(() => {
          setOffersForAsset([]);
        });
    }
  }, [option?.launcher_id]);

  const isExpired = useMemo(() => {
    if (!option) return false;
    return Date.now() / 1000 > option.expiration_seconds;
  }, [option]);

  const isPending = option?.created_height === null;
  const isActive = option?.created_height !== null && !isExpired;

  if (!option) {
    return (
      <>
        <Header title={t`Option Contract`} />
        <Container>
          <Card className='p-6'>
            <div className='text-center text-muted-foreground'>
              <Trans>Option contract not found</Trans>
            </div>
          </Card>
        </Container>
      </>
    );
  }

  return (
    <>
      <Header title={option.name || t`Unnamed Option`} />
      <Container>
        <Card className='mb-6'>
          <CardHeader className='pb-2'>
            <CardTitle className='flex items-center gap-2'>
              <FilePenLine className='h-5 w-5' />
              <Trans>Option Contract Details</Trans>
            </CardTitle>
          </CardHeader>
          <CardContent>
            <div className='flex items-center gap-4 mb-4'>
              <div
                className={`px-3 py-1 rounded-full text-sm font-medium ${
                  isPending
                    ? 'bg-yellow-100 text-yellow-800 dark:bg-yellow-900 dark:text-yellow-300'
                    : isActive
                      ? 'bg-green-100 text-green-800 dark:bg-green-900 dark:text-green-300'
                      : 'bg-red-100 text-red-800 dark:bg-red-900 dark:text-red-300'
                }`}
              >
                {isPending ? (
                  <Trans>Pending</Trans>
                ) : isActive ? (
                  <Trans>Active</Trans>
                ) : (
                  <Trans>Expired</Trans>
                )}
              </div>
              {isExpired && (
                <div className='flex items-center gap-1 text-red-600 dark:text-red-400'>
                  <AlertCircle className='h-4 w-4' />
                  <span className='text-sm'>
                    <Trans>This option has expired</Trans>
                  </span>
                </div>
              )}
            </div>

            <div className='grid grid-cols-1 md:grid-cols-3 gap-4'>
              <div className='flex items-center gap-2'>
                <Calendar className='h-4 w-4 text-muted-foreground' />
                <LabeledItem
                  label={t`Created`}
                  content={
                    option.created_timestamp
                      ? formatTimestamp(
                          option.created_timestamp,
                          'short',
                          'short',
                        )
                      : t`Pending confirmation`
                  }
                />
              </div>

              <div className='flex items-center gap-2'>
                <Clock className='h-4 w-4 text-muted-foreground' />
                <LabeledItem
                  label={t`Expires`}
                  content={formatTimestamp(
                    option.expiration_seconds,
                    'short',
                    'short',
                  )}
                />
              </div>
              <div className='flex items-center gap-2'>
                <LabeledItem
                  label={t`Block Height`}
                  content={option.created_height?.toString() ?? null}
                />
              </div>
            </div>
          </CardContent>
        </Card>

        <div className='grid grid-cols-1 lg:grid-cols-2 gap-6'>
          <div className='space-y-6'>
            <Card>
              <CardHeader>
                <CardTitle>
                  <Trans>Contract Details</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent className='space-y-4'>
                <LabeledItem label={t`Underlying Asset`} content={null}>
                  <AssetCoin
                    asset={option.underlying_asset}
                    amount={option.underlying_amount}
                    coinId={option.coin_id}
                  />
                  {option.underlying_asset.revocation_address && (
                    <RevocableWarning className='mt-2' />
                  )}
                </LabeledItem>

                <LabeledItem label={t`Strike Asset`} content={null}>
                  <AssetCoin
                    asset={option.strike_asset}
                    amount={option.strike_amount}
                    coinId={null}
                  />
                </LabeledItem>
              </CardContent>
            </Card>
          </div>
          {/* Local Offers Section */}
          {offersEnabled && offersForAsset.length > 0 && (
            <Card className='mb-6'>
              <CardHeader className='pb-2'>
                <CardTitle className='flex items-center gap-2'>
                  <Trans>Local Offers</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent>
                <div className='grid gap-2'>
                  {offersForAsset.map((localOffer) => {
                    const offerStatus = offerStatusLabel(localOffer.status);
                    const createdAt = localOffer.creation_timestamp
                      ? formatTimestamp(
                          localOffer.creation_timestamp,
                          'short',
                          'short',
                        )
                      : '';
                    return (
                      <div
                        key={localOffer.offer_id}
                        className='border rounded-lg p-3'
                      >
                        <div className='grid grid-cols-2 gap-4'>
                          <div>
                            <div className='text-sm font-medium mb-2'>
                              <Trans>Local Offer</Trans>
                            </div>
                            <div className='text-sm text-muted-foreground'>
                              <Trans>Status: {offerStatus}</Trans>
                            </div>
                            {localOffer.creation_timestamp && (
                              <div className='text-sm text-muted-foreground'>
                                <Trans>Created: {createdAt}</Trans>
                              </div>
                            )}
                          </div>
                          <div className='flex flex-col gap-1 justify-start'>
                            <Button
                              variant='outline'
                              size='sm'
                              onClick={() => {
                                navigate(
                                  `/offers/view_saved/${localOffer.offer_id}`,
                                );
                              }}
                            >
                              <Trans>View Local Offer</Trans>
                            </Button>
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </CardContent>
            </Card>
          )}
          <div className='space-y-6'>
            <Card>
              <CardHeader>
                <CardTitle>
                  <Trans>Technical Information</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent className='space-y-4'>
                <AddressItem
                  label={t`Option ID`}
                  address={option.launcher_id}
                />
                <AddressItem label={t`Coin ID`} address={option.coin_id} />
                <AddressItem label={t`Address`} address={option.address} />
              </CardContent>
            </Card>

            <Card>
              <CardHeader>
                <CardTitle>
                  <Trans>External Links</Trans>
                </CardTitle>
              </CardHeader>
              <CardContent className='space-y-2'>
                <Button
                  variant='outline'
                  onClick={() => {
                    openUrl(spacescanCoinUrl(option.coin_id, isTestnet));
                  }}
                  disabled={!network || network === 'unknown'}
                >
                  <img
                    src={spacescanLogo}
                    className='h-4 w-4 mr-2'
                    alt='Spacescan.io logo'
                  />
                  Spacescan.io
                </Button>
              </CardContent>
            </Card>
          </div>
        </div>
      </Container>
    </>
  );
}
