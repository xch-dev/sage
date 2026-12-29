import { discoverThemes, resolveThemeImage } from '@/lib/themes';
import { i18n } from '@lingui/core';
import { I18nProvider } from '@lingui/react';
import { useEffect, useRef, useState } from 'react';
import {
  createHashRouter,
  createRoutesFromElements,
  Navigate,
  Route,
  RouterProvider,
} from 'react-router-dom';
import { Slide, ToastContainer } from 'react-toastify';
import 'react-toastify/dist/ReactToastify.css';
import { ThemeProvider, useTheme } from 'theme-o-rama';
import { useLocalStorage } from 'usehooks-ts';
import { getStoredTheme, storeTheme } from './lib/themeStorage';
import { BiometricProvider } from './contexts/BiometricContext';
import { ErrorProvider } from './contexts/ErrorContext';
import {
  getBrowserLanguage,
  LanguageProvider,
  SupportedLanguage,
  useLanguage,
} from './contexts/LanguageContext';
import { PeerProvider } from './contexts/PeerContext';
import { PriceProvider } from './contexts/PriceContext';
import { PromptTurnProvider } from './contexts/PromptTurnContext';
import { SafeAreaProvider } from './contexts/SafeAreaContext';
import { UpdateProvider } from './contexts/UpdateContext';
import { WalletConnectProvider } from './contexts/WalletConnectContext';
import { VaultProvider } from './contexts/VaultContext';
import { WalletProvider } from './contexts/WalletContext';
import { StartupError } from './components/StartupError';
import useInitialization from './hooks/useInitialization';
import { useIgnoredTokens } from './hooks/useIgnoredTokens';
import { useTransactionFailures } from './hooks/useTransactionFailures';
import { loadCatalog } from './i18n';
import Addresses from './pages/Addresses';
import AddWallet from './pages/AddWallet';
import CollectionMetaData from './pages/CollectionMetaData';
import { ChangeVaultKeys } from './pages/ChangeVaultKeys';
import CreateProfile from './pages/CreateProfile';
import CreateVault from './pages/CreateVault';
import CreateWallet from './pages/CreateWallet';
import { DidList } from './pages/DidList';
import ImportVault from './pages/ImportVault';
import ImportWallet from './pages/ImportWallet';
import ImportWatchWallet from './pages/ImportWatchWallet';
import IssueToken from './pages/IssueToken';
import Login from './pages/Login';
import { MakeOffer } from './pages/MakeOffer';
import MintNft from './pages/MintNft';
import { MintOption } from './pages/MintOption';
import NewVault from './pages/NewVault';
import Nft from './pages/Nft';
import { NftList } from './pages/NftList';
import { Offer } from './pages/Offer';
import { Offers } from './pages/Offers';
import Option from './pages/Option';
import { OptionList } from './pages/OptionList';
import PeerList from './pages/PeerList';
import QRScanner from './pages/QrScanner';
import { RecoverVault } from './pages/RecoverVault';
import { ReplaceRecoveryKey } from './pages/ReplaceRecoveryKey';
import { SavedOffer } from './pages/SavedOffer';
import Send from './pages/Send';
import Settings from './pages/Settings';
import Themes from './pages/Themes';
import Token from './pages/Token';
import { TokenList } from './pages/TokenList';
import Transaction from './pages/Transaction';
import { Transactions } from './pages/Transactions';
import { VaultKeys } from './pages/VaultKeys';
import Wallet from './pages/Wallet';
import { AppsProvider } from '@/contexts/AppsContext.tsx';
import { AgentApprovals } from '@/components/AgentApprovals';
import { Announcer } from '@/components/Announcer';
import { HandleChangeDialog } from '@/components/HandleChangeDialog';
import { RustThemeSync } from '@/components/RustThemeSync.tsx';
import { Apps } from '@/pages/Apps.tsx';
import { platform } from '@tauri-apps/plugin-os';

// Theme-aware toast container component
function ThemeAwareToastContainer() {
  const { currentTheme } = useTheme();

  const toastTheme = currentTheme?.mostLike ?? 'light';

  return (
    <ToastContainer
      position='bottom-right'
      autoClose={5000}
      hideProgressBar={false}
      newestOnTop={false}
      closeOnClick
      rtl={false}
      pauseOnFocusLoss
      draggable
      pauseOnHover
      theme={toastTheme}
      transition={Slide}
      style={
        {
          '--toastify-toast-transition-timing': 'ease',
          '--toastify-toast-transition-duration': '750ms',
        } as React.CSSProperties
      }
    />
  );
}

const currentPlatform = platform();
const supportsSageApps =
  currentPlatform !== 'android' && currentPlatform !== 'ios';

const router = createHashRouter(
  createRoutesFromElements(
    <>
      <Route path='/' element={<Login />} />
      <Route path='/add' element={<AddWallet />} />
      <Route path='/create' element={<CreateWallet />} />
      <Route path='/create/vault' element={<CreateVault />} />
      <Route path='/import' element={<ImportWallet />} />
      <Route path='/import/addresses' element={<ImportWatchWallet />} />
      <Route path='/import/vault' element={<ImportVault />} />
      <Route path='/vault/new' element={<NewVault />} />
      <Route path='/wallet' element={<Wallet />}>
        <Route path='' element={<TokenList />} />
        <Route path='token/:asset_id' element={<Token />} />
        <Route path='issue-token' element={<IssueToken />} />
        <Route path='send/:asset_id' element={<Send />} />
      </Route>
      <Route path='/nfts' element={<Wallet />}>
        <Route path='' element={<NftList />} />
        <Route path=':launcher_id' element={<Nft />} />
        <Route path='collections/:collection_id' element={<NftList />} />
        <Route
          path='collections/:collection_id/metadata'
          element={<CollectionMetaData />}
        />
        <Route path='owners/:owner_did' element={<NftList />} />
        <Route path='minters/:minter_did' element={<NftList />} />
        <Route path='mint' element={<MintNft />} />
      </Route>
      <Route path='/dids' element={<Wallet />}>
        <Route path='' element={<DidList />} />
        <Route path='create' element={<CreateProfile />} />
      </Route>
      <Route path='/addresses' element={<Wallet />}>
        <Route path='' element={<Addresses />} />
      </Route>
      <Route path='/options' element={<Wallet />}>
        <Route path='' element={<OptionList />} />
        <Route path='mint' element={<MintOption />} />
        <Route path=':option_id' element={<Option />} />
      </Route>
      <Route path='/transactions' element={<Wallet />}>
        <Route path='' element={<Transactions />} />
        <Route path=':height' element={<Transaction />} />
      </Route>
      <Route path='/offers' element={<Wallet />}>
        <Route path='' element={<Offers />} />
        <Route path='make' element={<MakeOffer />} />
        <Route path='view/:offer' element={<Offer />} />
        <Route path='view_saved/:offer_id' element={<SavedOffer />} />
      </Route>
      <Route path='/keys' element={<Wallet />}>
        <Route path='' element={<VaultKeys />} />
        <Route path='change' element={<ChangeVaultKeys />} />
        <Route path='recover' element={<RecoverVault />} />
        <Route path='replace-recovery' element={<ReplaceRecoveryKey />} />
      </Route>
      <Route path='/apps' element={<Wallet />}>
        <Route
          index
          element={
            supportsSageApps ? <Apps /> : <Navigate to='/wallet' replace />
          }
        />
      </Route>
      <Route path='/settings' element={<Settings />} />
      <Route path='/settings/:section' element={<Settings />} />
      <Route path='/scan' element={<QRScanner />} />
      <Route path='/peers' element={<PeerList />} />
      <Route path='/themes' element={<Themes />} />
    </>,
  ),
);

export default function App() {
  const [locale, setLocale] = useLocalStorage<SupportedLanguage>(
    'locale',
    getBrowserLanguage,
  );
  // Read once: theme-o-rama reloads every theme when `defaultTheme` changes.
  const defaultTheme = useRef(getStoredTheme() ?? 'light').current;

  return (
    <LanguageProvider locale={locale} setLocale={setLocale}>
      <ThemeProvider
        discoverThemes={discoverThemes}
        imageResolver={resolveThemeImage}
        defaultTheme={defaultTheme}
        onThemeChange={storeTheme}
      >
        <SafeAreaProvider>
          <ErrorProvider>
            <BiometricProvider>
              <AppInner />
              <ThemeAwareToastContainer />
              <Announcer />
            </BiometricProvider>
          </ErrorProvider>
        </SafeAreaProvider>
      </ThemeProvider>
    </LanguageProvider>
  );
}

function AppInner() {
  const { initialized, startupError } = useInitialization();
  const { locale } = useLanguage();
  const [isLocaleInitialized, setIsLocaleInitialized] = useState(false);

  useTransactionFailures();
  useIgnoredTokens();

  useEffect(() => {
    const initLocale = async () => {
      await loadCatalog(locale);
      setIsLocaleInitialized(true);
    };
    void initLocale();
  }, [locale]);

  if (startupError) {
    return (
      isLocaleInitialized && (
        <I18nProvider i18n={i18n}>
          <StartupError error={startupError} />
        </I18nProvider>
      )
    );
  }

  return (
    initialized &&
    isLocaleInitialized && (
      <I18nProvider i18n={i18n}>
        <HandleChangeDialog />
        <WalletProvider>
          <VaultProvider>
            <RustThemeSync />
            <PeerProvider>
              <AppsProvider>
                <PromptTurnProvider>
                  {/* Outside WalletConnect, whose requests show what they're worth. */}
                  <PriceProvider>
                    <WalletConnectProvider>
                      <UpdateProvider>
                        <RouterProvider router={router} />
                      </UpdateProvider>
                    </WalletConnectProvider>
                  </PriceProvider>
                  {supportsSageApps && <AgentApprovals />}
                </PromptTurnProvider>
              </AppsProvider>
            </PeerProvider>
          </VaultProvider>
        </WalletProvider>
      </I18nProvider>
    )
  );
}
