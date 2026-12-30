import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import { useWallet } from '@/contexts/WalletContext';
import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { offersEnabled } from '@/lib/features';
import { splashProjectUrl } from '@/lib/urls';
import { clearState, fetchState } from '@/state';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import { openUrl } from '@tauri-apps/plugin-opener';
import { platform } from '@tauri-apps/plugin-os';
import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  commands,
  Network,
  NetworkConfig,
  WalletDefaults,
} from '../../bindings';
import { isValidU32 } from '../../validation';
import { SettingItem, SettingsSection } from './SettingsSection';

export function NetworkSettings() {
  const { addError } = useErrors();
  const { wallet } = useWallet();

  const [discoverPeers, setDiscoverPeers] = useState<boolean | null>(null);
  const [targetPeersText, setTargetPeersText] = useState<string | null>(null);
  const [network, setNetwork] = useState<string | null>(null);
  const [networks, setNetworks] = useState<Network[]>([]);

  const targetPeers =
    targetPeersText === null ? null : parseInt(targetPeersText);

  const invalidTargetPeers =
    targetPeers === null || !isValidU32(targetPeers, 1);

  const [config, setConfig] = useState<NetworkConfig | null>(null);
  const [mempoolDiscovery, setMempoolDiscovery] = useState<boolean | null>(
    null,
  );

  useEffect(() => {
    commands.networkConfig().then(setConfig).catch(addError);
    commands
      .getNetworks({})
      .then((data) => setNetworks(data.networks))
      .catch(addError);
  }, [addError]);

  return (
    <>
      <SettingsSection title={t`Network`}>
        <SettingItem
          label={t`Default Network`}
          description={t`Choose the network to connect to`}
          control={
            <Select
              value={network ?? config?.default_network ?? 'mainnet'}
              onValueChange={(name) => {
                if (name !== config?.default_network) {
                  if (config) {
                    setConfig({ ...config, default_network: name });
                  }
                  clearState();
                  commands
                    .setNetwork({ name })
                    .catch(addError)
                    .finally(() => {
                      fetchState();
                      setNetwork(name);
                    });
                }
              }}
            >
              <SelectTrigger
                id='network'
                aria-label={t`Default Network`}
                className='w-[140px]'
              >
                <SelectValue placeholder={<Trans>Select network</Trans>} />
              </SelectTrigger>
              <SelectContent>
                {networks.map((network) => (
                  <SelectItem key={network.name} value={network.name}>
                    {network.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          }
        />
      </SettingsSection>

      <SettingsSection title={t`Peers`}>
        <SettingItem
          label={t`Discover Peers`}
          description={t`Automatically discover and connect to peers`}
          control={
            <Switch
              checked={discoverPeers ?? config?.discover_peers ?? true}
              onCheckedChange={(checked) => {
                commands
                  .setDiscoverPeers({ discover_peers: checked })
                  .catch(addError)
                  .finally(() => setDiscoverPeers(checked));
              }}
            />
          }
        />
        <SettingItem
          label={t`Target Peers`}
          description={t`Number of peers to maintain connections with`}
          control={
            <Input
              type='number'
              className='w-[120px]'
              value={targetPeersText ?? config?.target_peers ?? 500}
              disabled={!(discoverPeers ?? config?.discover_peers)}
              onChange={(event) => setTargetPeersText(event.target.value)}
              onBlur={() => {
                if (invalidTargetPeers) return;

                if (targetPeers !== config?.target_peers) {
                  if (config) {
                    setConfig({ ...config, target_peers: targetPeers });
                  }
                  commands
                    .setTargetPeers({ target_peers: targetPeers })
                    .catch(addError);
                }
              }}
            />
          }
        />

        {wallet && (
          <SettingItem
            label={t`Connected Peers`}
            description={t`View and manage the peers you're connected to`}
            control={
              <Button variant='outline' size='sm' asChild>
                <Link to='/peers'>
                  <Trans>View Peers</Trans>
                </Link>
              </Button>
            }
          />
        )}
      </SettingsSection>

      <SyncSettings
        mempoolDiscovery={mempoolDiscovery ?? config?.mempool_discovery ?? true}
        setMempoolDiscovery={setMempoolDiscovery}
      />

      {offersEnabled && <SplashSettings />}
    </>
  );
}

interface SyncSettingsProps {
  mempoolDiscovery: boolean;
  setMempoolDiscovery: (mempoolDiscovery: boolean) => void;
}

function SyncSettings({
  mempoolDiscovery,
  setMempoolDiscovery,
}: SyncSettingsProps) {
  const { addError } = useErrors();

  const [defaults, setDefaults] = useState<WalletDefaults | null>(null);

  useEffect(() => {
    commands.defaultWalletConfig().then(setDefaults).catch(addError);
  }, [addError]);

  return (
    <SettingsSection title={t`Syncing`}>
      <SettingItem
        label={t`Delta Sync`}
        description={t`A more lightweight sync that only checks unseen blocks`}
        control={
          <Switch
            checked={defaults?.delta_sync ?? true}
            onCheckedChange={(checked) => {
              if (!defaults) return;
              setDefaults({ ...defaults, delta_sync: checked });
              commands.setDeltaSync({ delta_sync: checked }).catch(addError);
            }}
          />
        }
      />
      <SettingItem
        label={t`Mempool Discovery`}
        description={t`Look up pending transactions with Coinset, so they show before they're confirmed, even after a resync.`}
        control={
          <Switch
            checked={mempoolDiscovery}
            onCheckedChange={(checked) => {
              commands
                .setMempoolDiscovery({ mempool_discovery: checked })
                .catch(addError)
                .finally(() => setMempoolDiscovery(checked));
            }}
          />
        }
      />
    </SettingsSection>
  );
}

export function SplashSettings() {
  const { addError } = useErrors();
  const isMobile = platform() === 'ios' || platform() === 'android';

  const [savedUrl, setSavedUrl] = useState<string | null>(null);
  const [url, setUrl] = useState('');
  const [error, setError] = useState<string | null>(null);

  // Only the latest change is shown, such as a reset clicked, or more typed,
  // while the field is still being saved.
  const latestChange = useRef(0);
  const pendingSaves = useRef(0);
  /** Whether the field was edited since it was last saved or reset. */
  const isEdited = useRef(false);
  const isMounted = useRef(false);

  useEffect(() => {
    isMounted.current = true;
    return () => {
      isMounted.current = false;
    };
  }, []);

  useEffect(() => {
    commands
      .networkConfig()
      .then((config) => {
        setSavedUrl(config.splash_node_url);
        setUrl(config.splash_node_url);
      })
      .catch(addError);
  }, [addError]);

  /** Saves the URL, or goes back to the default if it's null. */
  const save = (url: string | null) => {
    const id = ++latestChange.current;
    pendingSaves.current += 1;
    isEdited.current = false;
    setError(null);

    commands
      .setSplashNodeUrl({ url })
      .then((saved) => {
        setSavedUrl(saved.url);
        if (id !== latestChange.current) return;
        setUrl(saved.url);
      })
      .catch((error) => {
        if (id !== latestChange.current) return;
        // The field isn't there to show it if the user has left the page.
        if (isMounted.current) setError(toCustomError(error).reason);
        else addError(toCustomError(error));
      })
      .finally(() => {
        pendingSaves.current -= 1;
      });
  };

  return (
    <SettingsSection
      title={t`Splash`}
      description={t`Splash is a peer-to-peer network for sharing offers. Nothing is sent to it unless you choose Submit to Splash on an offer.`}
    >
      <SettingItem
        label={t`Splash Node URL`}
        description={
          isMobile
            ? t`The node to submit offers to, started with --listen-offer-submission. If it runs on your computer, enter that computer's address, since localhost is this device. It must also accept connections from your network, for example with --listen-offer-submission 0.0.0.0:4000.`
            : t`The node to submit offers to, started with --listen-offer-submission. The default is a node on this computer.`
        }
        control={
          <div className='flex w-full gap-2 sm:w-[340px]'>
            <Input
              type='url'
              aria-label={t`Splash Node URL`}
              aria-invalid={error !== null}
              autoCapitalize='none'
              autoCorrect='off'
              spellCheck={false}
              value={url}
              disabled={savedUrl === null}
              onChange={(event) => {
                latestChange.current += 1;
                isEdited.current = true;
                setError(null);
                setUrl(event.target.value);
              }}
              onBlur={() => {
                // While a save is pending, the field can still show what was
                // there before it, so only an edit is saved over it.
                const isChanged =
                  pendingSaves.current > 0
                    ? isEdited.current
                    : url !== savedUrl;
                if (isChanged) save(url);
              }}
              onKeyDown={(event) => {
                if (event.key === 'Enter') event.currentTarget.blur();
              }}
            />
            <Button
              variant='outline'
              disabled={savedUrl === null}
              onClick={() => save(null)}
            >
              <Trans>Reset</Trans>
            </Button>
          </div>
        }
      >
        {error && (
          <p role='alert' className='mt-2 text-sm text-destructive'>
            {error}
          </p>
        )}
      </SettingItem>

      <SettingItem
        label={t`Get Splash`}
        description={t`You need a Splash node to submit offers. It's free software that you run yourself.`}
        control={
          <Button
            variant='outline'
            size='sm'
            onClick={() => openUrl(splashProjectUrl).catch(addError)}
          >
            <Trans>View on GitHub</Trans>
          </Button>
        }
      />
    </SettingsSection>
  );
}
