import { siteName } from '@/walletconnect/siteName';
import {
  commands,
  OfferHandleNft,
  OfferRecord,
  OfferRecordStatus,
  OfferSummary,
  TokenRecord,
  TransactionSummary,
} from '@/bindings';
import { Alert } from '@/components/ui/alert';
import { AddressLabels } from '@/components/AddressLabels';
import { FiatAmount } from '@/components/FiatAmount';
import { ActionBar } from '@/components/PageLayout';
import { TransactionReview } from '@/components/TransactionReview';
import { HandleResolution } from '@/components/HandleResolution';
import { unverifiedTrade } from '@/components/TakeOfferAmounts';
import { formatExactMojos } from '@/lib/formatExactMojos';
import { OfferCard } from '@/components/OfferCard';
import { OfferExpiredWarning } from '@/components/OfferExpiredWarning';
import { OfferExpiry } from '@/components/OfferExpiry';
import { OfferHandleNftWarning } from '@/components/OfferHandleNftWarning';
import { OfferSummaryCard } from '@/components/OfferSummaryCard';
import {
  OfferRevocationWarning,
  revocationAddress,
} from '@/components/RevocableWarning';
import { PartialOfferFeeNote } from '@/components/PartialOfferFeeNote';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { LoadingButton } from '@/components/ui/loading-button';
import { FeeAmountInput } from '@/components/ui/masked-input';
import { Switch } from '@/components/ui/switch';
import { usePromptTurn } from '@/contexts/PromptTurnContext';
import { useVault } from '@/contexts/VaultContext';
import { useWallet } from '@/contexts/WalletContext';
import { useBiometric } from '@/hooks/useBiometric';
import { useDefaultFee } from '@/hooks/useDefaultFee';
import { useAddressPrefix } from '@/hooks/useAddressHandles';
import { useErrors } from '@/hooks/useErrors';
import { useOfferExpired } from '@/hooks/useOfferExpired';
import { requestAttention } from '@/lib/attention';
import { useVaultOfferExpiry } from '@/hooks/useVaultOfferExpiry';
import { xchandlesEnabled } from '@/lib/features';
import { partialOfferedAmount } from '@/lib/partialOffers';
import { formatFungibleAmount } from '@/lib/transactionSummary';
import {
  decodeHexMessage,
  fromMojos,
  toMojos,
  isHex,
  normalizeAssetId,
  puzzleHash,
} from '@/lib/utils';
import { useWalletState } from '@/state';
import {
  Params,
  requiresApproval,
  WalletConnectCommand,
  walletConnectCommands,
} from '@/walletconnect/commands';
import { signedCoinSpends } from '@/walletconnect/commands/chip0002';
import { hasUnknownTerms } from '@/walletconnect/commands/offers';
import { requestError } from '@/walletconnect/errors';
import { expiredOfferError, isExpiredRequest } from '@/walletconnect/expiry';
import { handleCommand, shouldShowRequestError } from '@/walletconnect/handler';
import { OFFERS_PAGE } from '@/walletconnect/limits';
import { useRejectExpiredRequests } from '@/walletconnect/useRejectExpiredRequests';
import { assertVaultCanAnswer } from '@/walletconnect/vaultRequests';
import {
  approveChiaNamespace,
  ChiaNamespaceApproval,
} from '@/walletconnect/namespaces';
import {
  canQueueRequest,
  isSessionForAccount,
  TOO_MANY_PENDING_REQUESTS_ERROR,
  USER_REJECTED_ERROR,
  USER_REJECTED_PROPOSAL,
  walletAccount,
  WRONG_WALLET_ERROR,
} from '@/walletconnect/sessions';
import { t } from '@lingui/core/macro';
import { Trans } from '@lingui/react/macro';
import SignClient from '@walletconnect/sign-client';
import { SessionTypes, SignClientTypes } from '@walletconnect/types';
import BigNumber from 'bignumber.js';
import { AlertTriangleIcon } from 'lucide-react';
import {
  createContext,
  ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { formatNumber } from '../i18n';

export interface WalletConnectContextType {
  sessions: SessionTypes.Struct[];
  pair: (uri: string) => Promise<void>;
  disconnect: (topic: string) => Promise<void>;
  connecting: boolean;
}

export const WalletConnectContext = createContext<
  WalletConnectContextType | undefined
>(undefined);

type SessionRequest = SignClientTypes.EventArguments['session_request'];
type SessionProposal = SignClientTypes.EventArguments['session_proposal'];

interface PendingProposal {
  proposal: SessionProposal;
  approval: ChiaNamespaceApproval;
}

interface JsonRpcError {
  code: number;
  message: string;
  data?: string;
}

/** The account of the wallet and network active in Sage now, if any. */
async function activeAccount(): Promise<string | null> {
  const [{ wallet }, network] = await Promise.all([
    commands.getWallet({}),
    commands.getNetwork({}),
  ]);

  return wallet ? walletAccount(network.kind, wallet.fingerprint) : null;
}

export function WalletConnectProvider({ children }: { children: ReactNode }) {
  const { isReadOnly, isVault } = useWallet();
  const { addError } = useErrors();
  const { promptIfEnabled } = useBiometric();

  const [signClient, setSignClient] = useState<Awaited<
    ReturnType<typeof SignClient.init>
  > | null>(null);
  const [sessions, setSessions] = useState<SessionTypes.Struct[]>([]);
  const [pendingRequests, setPendingRequests] = useState<SessionRequest[]>([]);
  const [pendingProposal, setPendingProposal] =
    useState<PendingProposal | null>(null);
  const [connecting, setConnecting] = useState(false);

  // The queue is also kept in a ref, so that the cap and "answered once" checks
  // see requests added or removed since the last render.
  const pendingRef = useRef<SessionRequest[]>([]);
  const pendingProposalRef = useRef<PendingProposal | null>(null);
  const answeringRef = useRef(new Set<number>());

  const updatePending = useCallback(
    (update: (pending: SessionRequest[]) => SessionRequest[]) => {
      pendingRef.current = update(pendingRef.current);
      setPendingRequests(pendingRef.current);
    },
    [],
  );

  const updatePendingProposal = useCallback(
    (proposal: PendingProposal | null) => {
      pendingProposalRef.current = proposal;
      setPendingProposal(proposal);
    },
    [],
  );

  useEffect(() => {
    SignClient.init({
      projectId: '7a11dea2c7ab88dc4597d5d44eb79a18',
      relayUrl: 'wss://relay.walletconnect.org',
      metadata: {
        name: 'Sage Wallet',
        description: 'Sage Wallet',
        url: 'https://sagewallet.net',
        icons: [
          'https://github.com/xch-dev/sage/blob/main/src-tauri/icons/icon.png?raw=true',
        ],
      },
    }).then((client) => {
      setSignClient(client);
    });
  }, []);

  const respondWithError = useCallback(
    async (request: SessionRequest, error: JsonRpcError) => {
      if (!signClient) throw new Error('Sign client not initialized');

      await signClient.respond({
        topic: request.topic,
        response: { id: request.id, jsonrpc: '2.0', error },
      });
    },
    [signClient],
  );

  /**
   * Whether the request's session was approved for the wallet and network
   * active now. It's checked when a request arrives and again when it runs,
   * since the user can switch wallets while a prompt is open.
   */
  const isForActiveWallet = useCallback(
    async (request: SessionRequest) => {
      if (!signClient) return false;

      const account = await activeAccount();
      const session = signClient.session
        .getAll()
        .find((session) => session.topic === request.topic);

      return account !== null && isSessionForAccount(session, account);
    },
    [signClient],
  );

  const handleAndRespond = useCallback(
    async (request: SessionRequest, reserveCoins?: boolean) => {
      if (!signClient) {
        console.error('Sign client not initialized');
        return;
      }

      const method = request.params.request
        .method as keyof typeof walletConnectCommands;
      let result: unknown;

      try {
        result = await handleCommand(method, request.params.request.params, {
          promptIfEnabled,
          isReadOnly,
          reserveCoins,
        });
      } catch (error) {
        const response = requestError(error);
        if (shouldShowRequestError(method, error)) {
          addError({ kind: 'walletconnect', reason: response.message });
        }
        console.error('WalletConnect request failed:', error);

        await respondWithError(request, response);
        return;
      }

      // The command has run, so a failure to tell the site isn't reported as
      // the request failing, which could lead the user to repeat it.
      try {
        await signClient.respond({
          topic: request.topic,
          response: { id: request.id, jsonrpc: '2.0', result },
        });
      } catch (error) {
        console.error('WalletConnect response failed:', error);

        // Requests answered without a prompt weren't seen by the user.
        if (requiresApproval(method, request.params.request.params)) {
          addError({
            kind: 'walletconnect',
            reason: t`The request was completed, but the site could not be told, for example because it disconnected.`,
          });
        }
      }
    },
    [signClient, addError, promptIfEnabled, isReadOnly, respondWithError],
  );

  useEffect(() => {
    if (!signClient) return;

    setSessions(signClient.session.getAll());

    async function handleSessionProposal(proposal: SessionProposal) {
      if (!signClient) {
        console.error('Sign client not initialized');
        return;
      }

      setConnecting(false);

      try {
        const {
          params: { pairingTopic, requiredNamespaces, optionalNamespaces },
        } = proposal;

        if (!pairingTopic) {
          throw new Error('Pairing topic not found');
        }

        const approval = approveChiaNamespace(
          requiredNamespaces,
          optionalNamespaces,
        );

        // The session is for the active network, so the site must have asked
        // for it, whether as a required or an optional chain.
        const network = await commands.getNetwork({});
        const chains =
          (requiredNamespaces.chia ?? optionalNamespaces?.chia)?.chains ?? [];
        if (!chains.includes(`chia:${network.kind}`)) {
          throw new Error('The site asked for a network which is not active');
        }

        // One prompt at a time, so a proposal can't replace a prompt the
        // user is looking at. Nothing is awaited between this check and
        // showing the proposal, so two proposals can't both pass it.
        if (pendingProposalRef.current || pendingRef.current.length > 0) {
          throw new Error('Another request is waiting for the user');
        }

        // The user approves every session, including a new one on a pairing
        // which already exists, after seeing who is asking.
        updatePendingProposal({ proposal, approval });
        requestAttention();
      } catch (error) {
        const errorMessage =
          error instanceof Error ? error.message : 'Failed to connect';
        addError({ kind: 'walletconnect', reason: errorMessage });
        console.error('WalletConnect session proposal failed:', error);

        await signClient.reject({
          id: proposal.id,
          reason: {
            code: 4001,
            message: errorMessage,
          },
        });
      }
    }

    function handleProposalExpire({ id }: { id: number }) {
      if (pendingProposalRef.current?.proposal.id === id) {
        updatePendingProposal(null);
      }
    }

    async function handleSessionRequest(request: SessionRequest) {
      try {
        const method = request.params.request
          .method as keyof typeof walletConnectCommands;

        if (!walletConnectCommands[method]) {
          throw new Error(`Unsupported method: ${method}`);
        }

        let parsedParams: unknown;
        try {
          parsedParams = walletConnectCommands[method].paramsType.parse(
            request.params.request.params,
          );
        } catch (error) {
          console.error('Invalid parameters for method:', method, error);
          throw new Error(
            error instanceof Error
              ? error.message
              : `Invalid parameters for ${method}`,
          );
        }

        if (isExpiredRequest(method, request.params.request.params)) {
          throw expiredOfferError();
        }

        if (!(await isForActiveWallet(request))) {
          await respondWithError(request, WRONG_WALLET_ERROR);
          return;
        }

        if (requiresApproval(method, parsedParams)) {
          if (!canQueueRequest(pendingRef.current, request.topic)) {
            await respondWithError(request, TOO_MANY_PENDING_REQUESTS_ERROR);
            return;
          }

          if (isVault) {
            try {
              await assertVaultCanAnswer(method, parsedParams);
            } catch (error) {
              // Nothing else tells the user why nothing happened.
              const response = requestError(error);
              addError({ kind: 'walletconnect', reason: response.message });
              await respondWithError(request, response);
              return;
            }

            // Others could have been queued in the meantime.
            if (!canQueueRequest(pendingRef.current, request.topic)) {
              await respondWithError(request, TOO_MANY_PENDING_REQUESTS_ERROR);
              return;
            }
          }

          const wasEmpty = pendingRef.current.length === 0;
          updatePending((pending) => [...pending, request]);

          // Only the first prompt in the queue asks for attention, so a site
          // can't keep the window flashing.
          if (wasEmpty) requestAttention();
        } else {
          await handleAndRespond(request);
        }
      } catch (error) {
        console.error('WalletConnect session request failed:', error);

        await respondWithError(request, requestError(error)).catch((error) =>
          console.error('WalletConnect response failed:', error),
        );
      }
    }

    // WalletConnect drops requests which expire or whose session ends, and
    // they can no longer be answered.
    function handleRequestExpire({ id }: { id: number }) {
      updatePending((pending) => pending.filter((r) => r.id !== id));
    }

    async function handleSessionDelete() {
      if (!signClient) throw new Error('Sign client not initialized');

      const sessions = signClient.session.getAll();
      setSessions(sessions);
      updatePending((pending) =>
        pending.filter((r) => sessions.some((s) => s.topic === r.topic)),
      );
    }

    signClient.on('session_proposal', handleSessionProposal);
    signClient.on('proposal_expire', handleProposalExpire);
    signClient.on('session_request', handleSessionRequest);
    signClient.on('session_request_expire', handleRequestExpire);
    signClient.on('session_delete', handleSessionDelete);
    return () => {
      signClient.off('session_proposal', handleSessionProposal);
      signClient.off('proposal_expire', handleProposalExpire);
      signClient.off('session_request', handleSessionRequest);
      signClient.off('session_request_expire', handleRequestExpire);
      signClient.off('session_delete', handleSessionDelete);
    };
  }, [
    signClient,
    handleAndRespond,
    isVault,
    isForActiveWallet,
    respondWithError,
    updatePending,
    updatePendingProposal,
    addError,
  ]);

  useRejectExpiredRequests(
    pendingRequests,
    updatePending,
    signClient,
    answeringRef,
  );

  const pair = async (uri: string) => {
    if (!signClient) {
      console.error('Sign client not initialized');
      return;
    }

    try {
      setConnecting(true);
      await signClient.core.pairing.pair({ uri });
    } catch (error) {
      const errorMessage =
        error instanceof Error ? error.message : 'Failed to pair';
      addError({ kind: 'walletconnect', reason: errorMessage });
      console.error('WalletConnect pairing failed:', error);
      setConnecting(false);
    }
  };

  const disconnect = async (topic: string) => {
    if (!signClient) {
      console.error('Sign client not initialized');
      return;
    }

    try {
      await signClient.disconnect({
        topic,
        reason: { code: 4001, message: 'User disconnected' },
      });
      setSessions(signClient.session.getAll());
    } catch (error) {
      console.error('WalletConnect disconnect failed:', error);
    }
  };

  const isQueued = (request: SessionRequest) =>
    pendingRef.current.some((r) => r.id === request.id);

  const removeRequest = (request: SessionRequest) =>
    updatePending((pending) => pending.filter((r) => r.id !== request.id));

  // Each request is answered once, even when the dialog's Reject and its close
  // both fire, or the user rejects while an approval runs.
  const approveRequest = async (
    request: SessionRequest,
    reserveCoins?: boolean,
  ) => {
    if (!isQueued(request) || answeringRef.current.has(request.id)) return;

    // The request stays queued while it runs, so its dialog stays open.
    answeringRef.current.add(request.id);

    try {
      // The user may have switched wallets or networks while the prompt was
      // open, and the session can't use another wallet.
      let isActive: boolean;
      try {
        isActive = await isForActiveWallet(request);
      } catch (error) {
        await respondWithError(request, {
          code: 4001,
          message:
            error instanceof Error
              ? error.message
              : 'Failed to check the active wallet',
        });
        throw error;
      }

      if (isActive) {
        await handleAndRespond(request, reserveCoins);
      } else {
        addError({
          kind: 'walletconnect',
          reason: t`The site connected to another wallet or network, so its request was refused.`,
        });
        await respondWithError(request, WRONG_WALLET_ERROR);
      }
    } catch (error) {
      console.error('WalletConnect request failed:', error);
    } finally {
      answeringRef.current.delete(request.id);
      removeRequest(request);
    }
  };

  const rejectRequest = async (request: SessionRequest) => {
    if (!isQueued(request) || answeringRef.current.has(request.id)) return;

    removeRequest(request);

    try {
      await respondWithError(request, USER_REJECTED_ERROR);
    } catch (error) {
      console.error('WalletConnect reject failed:', error);
    }
  };

  const approveProposal = async () => {
    const pending = pendingProposalRef.current;
    if (!signClient || !pending) return;

    updatePendingProposal(null);

    try {
      // The session is for the wallet and network active when the user
      // approves, which is the one the dialog showed.
      const account = await activeAccount();

      if (!account) {
        throw new Error('No active wallet');
      }

      const { acknowledged } = await signClient.approve({
        id: pending.proposal.id,
        namespaces: {
          chia: {
            accounts: [account],
            methods: pending.approval.methods,
            events: pending.approval.events,
          },
        },
      });

      await acknowledged();
      setSessions(signClient.session.getAll());
    } catch (error) {
      const errorMessage =
        error instanceof Error ? error.message : 'Failed to connect';
      addError({ kind: 'walletconnect', reason: errorMessage });
      console.error('WalletConnect session approval failed:', error);

      // Tell the site, so it doesn't wait for the proposal to expire. This
      // fails if the approval already reached it.
      await signClient
        .reject({
          id: pending.proposal.id,
          reason: { code: 4001, message: errorMessage },
        })
        .catch((error) =>
          console.warn('WalletConnect proposal rejection failed:', error),
        );
    }
  };

  const rejectProposal = async () => {
    const pending = pendingProposalRef.current;
    if (!signClient || !pending) return;

    updatePendingProposal(null);

    try {
      await signClient.reject({
        id: pending.proposal.id,
        reason: USER_REJECTED_PROPOSAL,
      });
    } catch (error) {
      console.error('WalletConnect session rejection failed:', error);
    }
  };

  const promptId = pendingProposal?.proposal.id ?? pendingRequests[0]?.id;
  const hasTurn = usePromptTurn(
    'walletconnect',
    promptId === undefined ? null : String(promptId),
  );

  return (
    <WalletConnectContext.Provider
      value={{ pair, sessions, disconnect, connecting }}
    >
      {children}
      {!hasTurn ? null : pendingProposal ? (
        <ProposalDialog
          pending={pendingProposal}
          approve={approveProposal}
          reject={rejectProposal}
        />
      ) : (
        pendingRequests.length > 0 && (
          <RequestDialog
            key={pendingRequests[0].id}
            request={pendingRequests[0]}
            approve={approveRequest}
            reject={rejectRequest}
            signClient={signClient}
          />
        )
      )}
    </WalletConnectContext.Provider>
  );
}

interface RequestDialogProps {
  request: SessionRequest;
  approve: (request: SessionRequest, reserveCoins?: boolean) => void;
  reject: (request: SessionRequest) => void;
  signClient: InstanceType<typeof SignClient> | null;
}

interface CommandDialogProps<T extends WalletConnectCommand> {
  params: Partial<Params<T>>;
  /** The fee that will be used, as edited in the dialog's footer. */
  feeMojos?: string | number | null;
  /**
   * Replaces params of the request with what the dialog shows, so that what's
   * approved is what was displayed rather than what's worked out afterwards.
   */
  onParamsChange?: (overrides: Record<string, unknown>) => void;
  /** Whether the dialog has shown enough for the request to be approved. */
  onReadyChange?: (isReady: boolean) => void;
}

function EditableFee({
  label = t`Fee`,
  suggestedFeeMojos,
  onFeeChange,
}: {
  label?: string;
  suggestedFeeMojos: string | number | undefined;
  onFeeChange?: (feeMojos: string | null) => void;
}) {
  const walletState = useWalletState();
  const { fee: defaultFee } = useDefaultFee();
  const precision = walletState.sync.unit.precision;

  const suggestedDisplay = fromMojos(
    suggestedFeeMojos || 0,
    precision,
  ).toString();
  const [feeValue, setFeeValue] = useState<string>(suggestedDisplay);
  const [isEditing, setIsEditing] = useState(false);

  const handleFeeChange = (values: {
    floatValue: number | undefined;
    value: string;
  }) => {
    setFeeValue(values.value);
    if (onFeeChange) {
      onFeeChange(toMojos(values.value || '0', precision));
    }
  };

  const applyDefaultFee = () => {
    setFeeValue(defaultFee);
    setIsEditing(true);
    if (onFeeChange) {
      onFeeChange(toMojos(defaultFee || '0', precision));
    }
  };

  if (!isEditing) {
    return (
      <div className='flex flex-wrap items-center gap-x-3 gap-y-1'>
        <div className='font-medium'>
          {label}{' '}
          <span className='text-xs text-muted-foreground'>
            (<Trans>suggested by dApp</Trans>)
          </span>
        </div>
        <div className='flex items-center gap-2'>
          <div className='text-sm text-muted-foreground'>
            {formatExactMojos(suggestedFeeMojos || 0, precision)}{' '}
            {walletState.sync.unit.ticker}
          </div>
          <Button
            variant='outline'
            size='sm'
            className='h-6 text-xs'
            onClick={() => setIsEditing(true)}
          >
            <Trans>Edit</Trans>
          </Button>
          {parseFloat(defaultFee) > 0 && (
            <Button
              variant='outline'
              size='sm'
              className='h-6 text-xs'
              onClick={applyDefaultFee}
            >
              <Trans>Use Default</Trans>
            </Button>
          )}
        </div>
      </div>
    );
  }

  return (
    <div>
      <div className='font-medium'>{label}</div>
      <div className='flex items-center gap-2 mt-1'>
        <div className='flex-1'>
          <FeeAmountInput
            allowAuto={false}
            value={feeValue}
            onValueChange={handleFeeChange}
          />
        </div>
        <Button
          variant='ghost'
          size='sm'
          className='h-8 text-xs'
          onClick={() => {
            setFeeValue(suggestedDisplay);
            setIsEditing(false);
            if (onFeeChange) {
              onFeeChange(null);
            }
          }}
        >
          <Trans>Reset</Trans>
        </Button>
      </div>
    </div>
  );
}

function SignCoinSpendsDialog({
  params,
  onReadyChange,
}: CommandDialogProps<'chip0002_signCoinSpends'>) {
  const [summary, setSummary] = useState<TransactionSummary | null>(null);
  const { isVault } = useWallet();
  const { addError } = useErrors();

  const isLoaded = summary !== null;

  useEffect(() => {
    onReadyChange?.(isLoaded);
  }, [isLoaded, onReadyChange]);

  useEffect(() => {
    commands
      .viewCoinSpends({
        coin_spends: signedCoinSpends({ coinSpends: params.coinSpends ?? [] }),
        for_signing: true,
      })
      .then((data) => setSummary(data.summary))
      .catch(addError);
  }, [params, addError]);

  return summary ? (
    <div className='space-y-4'>
      <TransactionReview summary={summary} source='external' />
      {isVault && (
        <p className='text-sm text-muted-foreground'>
          <Trans>
            The site decides when to submit this. Until it&apos;s confirmed or
            expires, the vault&apos;s coins in it can&apos;t be used for
            anything else.
          </Trans>
        </p>
      )}
    </div>
  ) : (
    <div className='p-4 text-center'>Loading transaction summary...</div>
  );
}

function MessageToSign(params: { message: string }) {
  const [showDecoded, setShowDecoded] = useState(false);
  const isHexMessage = isHex(params.message);
  const message = isHexMessage
    ? !showDecoded
      ? params.message
      : decodeHexMessage(params.message)
    : params.message;

  return (
    <div className='space-y-2'>
      <div className='flex items-center justify-between gap-2 flex-wrap'>
        <div className='font-medium'>
          Message{' '}
          {isHexMessage && showDecoded && (
            <span className='text-xs text-muted-foreground ml-1'>
              (Decoded)
            </span>
          )}
        </div>
        {isHexMessage && (
          <div className='flex items-center gap-2'>
            <span className='text-sm text-muted-foreground whitespace-nowrap'>
              Show decoded
            </span>
            <Switch checked={showDecoded} onCheckedChange={setShowDecoded} />
          </div>
        )}
      </div>
      <div className='text-sm text-muted-foreground break-all font-mono bg-muted p-2 rounded whitespace-pre-wrap'>
        {message}
      </div>
    </div>
  );
}

function SignMessageDialog({
  params,
}: CommandDialogProps<'chip0002_signMessage'>) {
  return (
    <div className='space-y-4 p-4'>
      <div className='space-y-2'>
        <div className='font-medium'>Public Key</div>
        <div className='text-sm text-muted-foreground break-all font-mono bg-muted p-2 rounded'>
          {params.publicKey}
        </div>
      </div>
      <MessageToSign message={params.message ?? ''} />
    </div>
  );
}

function SignMessageByAddressDialog({
  params,
}: CommandDialogProps<'chia_signMessageByAddress'>) {
  return (
    <div className='space-y-4 p-4'>
      <div className='space-y-2'>
        <div className='font-medium'>Address</div>
        <div className='text-sm text-muted-foreground break-all font-mono bg-muted p-2 rounded'>
          {params.address}
        </div>
      </div>
      <MessageToSign message={params.message ?? ''} />
    </div>
  );
}

/** What a fill of a partial offer pays and receives. */
function PartialFillAmount({
  offer,
  amount,
}: {
  offer: OfferSummary;
  amount: string | number | undefined;
}) {
  const partial = offer.partial;
  const requested = offer.taker[0]?.asset;
  const offered = offer.maker[0]?.asset;

  if (!partial || !requested || !offered) return null;

  const pays = amount ?? partial.remaining_requested_amount;
  const receives =
    pays === null ? null : partialOfferedAmount(partial, BigNumber(pays));

  if (pays === null || receives === null) return null;

  const paysText = `${formatNumber({
    value: fromMojos(pays, requested.precision),
    minimumFractionDigits: 0,
    maximumFractionDigits: requested.precision,
  })} ${requested.ticker ?? requested.name ?? ''}`;
  const receivesText = `${formatNumber({
    value: fromMojos(receives, offered.precision),
    minimumFractionDigits: 0,
    maximumFractionDigits: offered.precision,
  })} ${offered.ticker ?? offered.name ?? ''}`;

  return (
    <div className='rounded-md border p-3 text-sm'>
      {amount === undefined ? (
        <Trans>
          This takes everything that&apos;s left of the partial offer: you pay{' '}
          {paysText} and receive {receivesText}.
        </Trans>
      ) : (
        <Trans>
          This takes a part of the partial offer: you pay {paysText} and receive{' '}
          {receivesText}.
        </Trans>
      )}
    </div>
  );
}

function TakeOfferDialog({
  params,
  feeMojos,
  onParamsChange,
  onReadyChange,
}: CommandDialogProps<'chia_takeOffer'>) {
  const [offer, setOffer] = useState<OfferSummary | null>(null);
  const [status, setStatus] = useState<OfferRecordStatus | null>(null);
  const [handleNfts, setHandleNfts] = useState<OfferHandleNft[]>([]);
  const [failed, setFailed] = useState(false);
  const [isLoaded, setIsLoaded] = useState(false);
  const { addError } = useErrors();

  // The status is from when the offer was shown, so the expiry is also
  // watched while the request waits to be approved. The wallet checks it again
  // before signing.
  const reachedExpiry = useOfferExpired(offer?.expiration_timestamp);
  const isExpired = status === 'expired' || reachedExpiry;

  useEffect(() => {
    onReadyChange?.(
      isLoaded && !isExpired && offer !== null && !unverifiedTrade(offer),
    );
  }, [isLoaded, isExpired, offer, onReadyChange]);

  useEffect(() => {
    // The offer can't be approved until it has been shown.
    let active = true;
    setIsLoaded(false);
    setFailed(false);
    setOffer(null);

    commands
      .viewOffer({ offer: params.offer ?? '' })
      .then((data) => {
        if (!active) return;
        setOffer(data.offer);
        setStatus(data.status);
        setHandleNfts(data.handle_nfts ?? []);

        // Without an amount, a partial offer is taken for what's left of it.
        // That's fixed to what's shown here, so that a fill by someone else
        // in the meantime fails the request instead of changing the trade.
        const remaining = data.offer.partial?.remaining_requested_amount;

        if (data.offer.partial && params.amount === undefined) {
          if (remaining === null || remaining === undefined) return;
          onParamsChange?.({ amount: remaining });
        }

        setIsLoaded(true);
      })
      .catch((error) => {
        if (!active) return;
        setFailed(true);
        addError(error);
      });
    return () => {
      active = false;
    };
  }, [params, addError, onParamsChange]);

  return (
    <div className='space-y-3'>
      {isExpired && <OfferExpiredWarning />}
      <OfferHandleNftWarning handleNfts={handleNfts} />
      {offer?.partial && (
        <PartialFillAmount offer={offer} amount={params.amount} />
      )}
      {offer?.partial && (
        <PartialOfferFeeNote
          partial={offer.partial}
          feeMojos={feeMojos ?? params.fee ?? 0}
        />
      )}
      {failed ? (
        <p role='alert'>
          <Trans>
            Sage could not verify this offer. Reject the request and ask the
            site for a new offer.
          </Trans>
        </p>
      ) : offer ? (
        <OfferCard summary={offer} compact taking />
      ) : (
        <div className='p-4 text-center'>
          <Trans>Loading offer details...</Trans>
        </div>
      )}
    </div>
  );
}

function CreatePartialOfferDialog({
  params,
  onParamsChange,
  onReadyChange,
}: CommandDialogProps<'chia_createPartialOffer'>) {
  const walletState = useWalletState();
  const xchPrecision = walletState.sync.unit.precision;
  const { offerAsset, requestAsset } = params;
  const { addError } = useErrors();
  const expiry = useVaultOfferExpiry(params.expiresAt, onParamsChange);

  // When the site doesn't say whether the requested CAT is revocable, the
  // wallet uses what it knows about the CAT. That's looked up before the
  // request can be approved, and then made part of the request, so that the
  // terms which are shown are the ones that are signed.
  const requestedAssetId = requestAsset?.assetId;
  const givenHiddenPuzzleHash = requestAsset?.hiddenPuzzleHash;
  const prefix = useAddressPrefix();
  const [knownAddress, setKnownAddress] = useState<string | null>(null);

  useEffect(() => {
    if (!requestAsset || !requestedAssetId || givenHiddenPuzzleHash) return;

    onReadyChange?.(false);

    commands
      .getToken({ asset_id: requestedAssetId })
      .then(({ token }) => {
        const address = token?.revocation_address ?? null;

        setKnownAddress(address);

        if (address) {
          onParamsChange?.({
            requestAsset: {
              ...requestAsset,
              hiddenPuzzleHash: puzzleHash(address),
            },
          });
        }

        onReadyChange?.(true);
      })
      .catch(addError);
  }, [
    requestAsset,
    requestedAssetId,
    givenHiddenPuzzleHash,
    onParamsChange,
    onReadyChange,
    addError,
  ]);

  const formatAsset = (asset: { assetId: string; amount: string | number }) => {
    const precision = asset.assetId === '' ? xchPrecision : 3;
    const amount = formatNumber({
      value: fromMojos(asset.amount, precision),
      minimumFractionDigits: 0,
      maximumFractionDigits: precision,
    });

    return `${amount} ${asset.assetId || walletState.sync.unit.ticker}`;
  };

  if (!offerAsset || !requestAsset)
    return <DefaultCommandDialog params={params} />;

  return (
    <div className='space-y-4 p-4'>
      <Alert variant='warning'>
        <Trans>
          The offered amount is locked on chain as soon as you approve this.
          Anyone with the offer can then take a part of it at the same price,
          until nothing is left or you cancel it.
        </Trans>
      </Alert>
      <OfferRevocationWarning
        address={knownAddress}
        hiddenPuzzleHash={givenHiddenPuzzleHash}
        prefix={prefix}
      />
      <div>
        <div className='font-medium mb-1'>
          <Trans>Offering</Trans>
        </div>
        <div className='text-sm break-all'>{formatAsset(offerAsset)}</div>
      </div>
      <div>
        <div className='font-medium mb-1'>
          <Trans>Requesting</Trans>
        </div>
        <div className='text-sm break-all'>{formatAsset(requestAsset)}</div>
      </div>
      {params.minRequestAmount !== undefined && (
        <div>
          <div className='font-medium mb-1'>
            <Trans>Smallest Fill</Trans>
          </div>
          <div className='text-sm break-all'>
            {formatAsset({
              assetId: requestAsset.assetId,
              amount: params.minRequestAmount,
            })}
          </div>
        </div>
      )}
      {params.requiredFee !== undefined && (
        <div>
          <div className='font-medium mb-1'>
            <Trans>Required Fee Per Fill</Trans>
          </div>
          <div className='text-sm'>
            {formatAsset({ assetId: '', amount: params.requiredFee })}
          </div>
        </div>
      )}
      <OfferExpiry
        expiresAt={expiry.expiresAt}
        isVaultDefault={expiry.isDefault}
      />
    </div>
  );
}

function ImportOfferDialog({ params }: CommandDialogProps<'chia_importOffer'>) {
  const [offer, setOffer] = useState<OfferSummary | null>(null);
  const { addError } = useErrors();

  useEffect(() => {
    commands
      .viewOffer({ offer: params.offer ?? '' })
      .then((data) => setOffer(data.offer))
      .catch(addError);
  }, [params, addError]);

  return (
    <div className='space-y-3'>
      <div className='text-sm text-muted-foreground'>
        <Trans>
          This saves the offer in your wallet. Nothing is signed or spent.
        </Trans>
      </div>
      {offer ? (
        <OfferCard summary={offer} compact />
      ) : (
        <div className='p-4 text-center'>
          <Trans>Loading offer details...</Trans>
        </div>
      )}
    </div>
  );
}

function CreateOfferDialog({
  params,
  onParamsChange,
  onReadyChange,
}: CommandDialogProps<'chia_createOffer'>) {
  const walletState = useWalletState();
  const { vault } = useVault();
  const expiry = useVaultOfferExpiry(params.expiresAt, onParamsChange);
  const prefix = useAddressPrefix();
  const { addError } = useErrors();
  const { requestAssets } = params;
  // The requested assets once the wallet has looked up the ones it has to.
  const [knownAssets, setKnownAssets] = useState(requestAssets);
  const revocableAssets =
    knownAssets?.filter((asset) => asset.hiddenPuzzleHash) ?? [];

  // As for partial offers, what the wallet knows about the requested CATs is
  // made part of the request, so that the terms which are shown are signed.
  useEffect(() => {
    if (!requestAssets?.some(hasUnknownTerms)) return;

    onReadyChange?.(false);

    Promise.all(
      requestAssets.map(async (asset) => {
        if (!hasUnknownTerms(asset)) return asset;

        const { token } = await commands.getToken({ asset_id: asset.assetId });
        const address = token?.revocation_address;

        return address
          ? { ...asset, hiddenPuzzleHash: puzzleHash(address) }
          : asset;
      }),
    )
      .then((assets) => {
        if (assets.some((asset, i) => asset !== requestAssets[i])) {
          onParamsChange?.({ requestAssets: assets });
        }

        setKnownAssets(assets);

        onReadyChange?.(true);
      })
      .catch(addError);
  }, [requestAssets, onParamsChange, onReadyChange, addError]);

  return (
    <div className='space-y-4 p-4'>
      {revocableAssets.length > 0 && (
        <div className='rounded-lg bg-amber-50 dark:bg-amber-950 p-4 border border-amber-200 dark:border-amber-800'>
          <div className='flex items-start gap-3'>
            <AlertTriangleIcon className='h-5 w-5 text-amber-500 mt-0.5' />
            <div>
              <h4 className='font-medium text-amber-800 dark:text-amber-200'>
                <Trans>Warning: Revocable Assets</Trans>
              </h4>
              <p className='text-sm text-amber-700 dark:text-amber-300 mt-1'>
                <Trans>
                  These assets can be taken back at any time, even after you
                  receive them. Usually only the issuer can do that, but check
                  that you trust whoever has the address for each one.
                </Trans>
              </p>
              {revocableAssets.map((asset) => (
                <div
                  key={asset.assetId}
                  className='mt-2 break-all font-mono text-xs text-amber-700 dark:text-amber-300'
                >
                  <div>{asset.assetId}</div>
                  <div>
                    {revocationAddress(asset.hiddenPuzzleHash ?? '', prefix)}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}
      <div>
        <div className='font-medium mb-2'>Offering</div>
        <ul className='list-disc list-inside space-y-1'>
          {params.offerAssets?.map((asset) => (
            <li key={asset.assetId} className='text-sm'>
              {formatNumber({
                value: fromMojos(
                  asset.amount,
                  asset.assetId === '' ? walletState.sync.unit.precision : 3,
                ),
                minimumFractionDigits: 0,
                maximumFractionDigits:
                  asset.assetId === '' ? walletState.sync.unit.precision : 3,
              })}{' '}
              {asset.assetId || 'XCH'}
            </li>
          ))}
        </ul>
      </div>
      <div>
        <div className='font-medium mb-2'>Requesting</div>
        <ul className='list-disc list-inside space-y-1'>
          {params.requestAssets?.map((asset) => (
            <li key={asset.assetId} className='text-sm'>
              {formatNumber({
                value: fromMojos(
                  asset.amount,
                  asset.assetId === '' ? walletState.sync.unit.precision : 3,
                ),
                minimumFractionDigits: 0,
                maximumFractionDigits:
                  asset.assetId === '' ? walletState.sync.unit.precision : 3,
              })}{' '}
              {asset.assetId || 'XCH'}
            </li>
          ))}
        </ul>
      </div>
      {vault?.offer_mode && vault.offer_mode !== 'normal' && (
        <p className='text-sm text-muted-foreground'>
          <Trans>
            This vault first moves what you offer into coins that are only for
            this offer. It can&apos;t be taken until that&apos;s confirmed.
          </Trans>
        </p>
      )}
      <OfferExpiry
        expiresAt={expiry.expiresAt}
        isVaultDefault={expiry.isDefault}
      />
    </div>
  );
}

function PreSplitNote({
  fee,
  reserveCoins,
}: {
  fee: string | number;
  reserveCoins: boolean;
}) {
  const { unit } = useWalletState().sync;
  return (
    <div className='mb-3 space-y-1 text-sm'>
      <div className='flex flex-wrap items-center gap-x-3'>
        <span className='font-medium'>
          {reserveCoins ? (
            <Trans>Reservation fee</Trans>
          ) : (
            <Trans>Split fee, if needed</Trans>
          )}
        </span>
        <span>
          {formatExactMojos(fee, unit.precision)} {unit.ticker}
        </span>
      </div>
      <p className='text-muted-foreground'>
        {reserveCoins ? (
          <Trans>
            This vault reserves coins even if the amounts match exactly. You pay
            the reservation fee even if nobody takes the offer.
          </Trans>
        ) : (
          <Trans>
            Exact coins skip the split. Otherwise, you pay this fee even if
            nobody takes the offer. The offer stays pending until the split
            confirms.
          </Trans>
        )}
      </p>
    </div>
  );
}

function CancelOfferDialog({ params }: CommandDialogProps<'chia_cancelOffer'>) {
  const [record, setRecord] = useState<OfferRecord | null>(null);
  const { addError } = useErrors();

  useEffect(() => {
    commands
      .getOffer({ offer_id: params.id ?? '' })
      .then((data) => setRecord(data.offer))
      .catch(addError);
  }, [params, addError]);

  return (
    <div className='space-y-2 p-4'>
      <div className='font-medium'>Offer ID</div>
      <div className='text-sm text-muted-foreground'>{params.id}</div>

      {params.offChain && (
        <Alert variant='warning'>
          <Trans>
            This only deletes the offer from your wallet. It stays valid, so
            anyone who already has it can still take it, and you will not be
            able to cancel it on-chain unless you import it again.
          </Trans>
        </Alert>
      )}

      {record && (
        <div className='border rounded-md'>
          <OfferSummaryCard record={record} content={null} />
        </div>
      )}
    </div>
  );
}

function SendDialog({ params }: CommandDialogProps<'chia_send'>) {
  const walletState = useWalletState();
  const assetId = params.assetId || null;
  const precision = assetId ? 3 : walletState.sync.unit.precision;
  const amount = fromMojos(params.amount ?? 0, precision);

  return (
    <div className='space-y-4'>
      <div className='rounded-lg border p-4'>
        <div className='flex items-end justify-between gap-3'>
          <div className='min-w-0'>
            <div className='text-sm text-muted-foreground'>
              <Trans>You Send</Trans>
            </div>
            <div className='text-xl font-semibold wrap-anywhere'>
              {formatFungibleAmount({
                mojos: BigNumber(params.amount ?? 0),
                precision,
                ticker: assetId ? 'CAT' : walletState.sync.unit.ticker,
              })}
            </div>
          </div>
          <div className='shrink-0 text-sm text-muted-foreground'>
            <FiatAmount assetId={assetId} amount={amount.toString()} />
          </div>
        </div>
        {assetId && (
          <div className='mt-2 text-xs text-muted-foreground'>
            <Trans>Asset ID</Trans>{' '}
            <span className='font-mono break-all'>{assetId}</span>
          </div>
        )}
      </div>
      <div className='space-y-1 rounded-lg border p-4'>
        <div className='text-sm text-muted-foreground'>
          <Trans>To</Trans>
        </div>
        <AddressLabels address={params.address} />
        <div className='font-mono text-xs break-all'>{params.address}</div>
        <HandleResolution value={params.address ?? ''} />
      </div>
    </div>
  );
}

function UpdateCatDialog({ params }: CommandDialogProps<'chia_updateCat'>) {
  const [token, setToken] = useState<TokenRecord | null | undefined>(undefined);
  const { addError } = useErrors();
  const assetId = normalizeAssetId(params.assetId ?? '');

  useEffect(() => {
    commands
      .getToken({ asset_id: assetId })
      .then((data) => setToken(data.token))
      .catch(addError);
  }, [assetId, addError]);

  const rows: [string, string | null | undefined, string | undefined][] = [
    ['Name', token?.name, params.name],
    ['Ticker', token?.ticker, params.ticker],
    ['Description', token?.description, params.description],
  ];

  return (
    <div className='space-y-4 p-4'>
      <div className='rounded-lg bg-amber-50 dark:bg-amber-950 p-4 border border-amber-200 dark:border-amber-800'>
        <div className='flex items-start gap-3'>
          <AlertTriangleIcon className='h-5 w-5 text-amber-500 mt-0.5' />
          <p className='text-sm text-amber-700 dark:text-amber-300'>
            The site chose these labels. Anyone can name a token anything, so
            check the asset id below before approving. This changes only how the
            token is shown in this wallet.
          </p>
        </div>
      </div>
      <div className='space-y-2'>
        <div className='font-medium'>Asset Id</div>
        <div className='text-sm text-muted-foreground break-all font-mono bg-muted p-2 rounded'>
          {assetId}
        </div>
      </div>
      {token === null && (
        <div className='text-sm text-destructive'>
          This wallet does not hold this CAT, so the request will fail.
        </div>
      )}
      {rows
        .filter(([, , proposed]) => proposed !== undefined)
        .map(([label, current, proposed]) => (
          <div key={label}>
            <div className='font-medium'>{label}</div>
            <div className='text-sm text-muted-foreground'>
              {current ? `${current} → ` : ''}
              <span className='text-foreground'>{proposed}</span>
            </div>
          </div>
        ))}
      {params.iconUrl && (
        <div>
          <div className='font-medium'>Icon</div>
          <div className='flex items-center gap-3 mt-1'>
            <img
              src={params.iconUrl}
              alt=''
              className='h-10 w-10 rounded-full'
              referrerPolicy='no-referrer'
            />
            <span className='text-xs text-muted-foreground break-all'>
              {params.iconUrl}
            </span>
          </div>
        </div>
      )}
    </div>
  );
}

function GetContactsDialog({ params }: CommandDialogProps<'chia_getContacts'>) {
  const search = params?.search;

  return (
    <div className='space-y-2 p-4'>
      <p className='text-sm text-muted-foreground'>
        {search ? (
          <Trans>
            The site wants to read the contacts in your address book matching{' '}
            <span className='font-mono text-foreground'>{search}</span>,
            including their names, notes, addresses, and handles. Your address
            book is shared by all of your wallets on this network.
          </Trans>
        ) : (
          <Trans>
            The site wants to read the contacts in your address book, including
            their names, notes, addresses, and handles. Your address book is
            shared by all of your wallets on this network.
          </Trans>
        )}
      </p>
    </div>
  );
}

function ShareOfferDataWarning() {
  return (
    <div className='rounded-lg bg-amber-50 dark:bg-amber-950 p-4 border border-amber-200 dark:border-amber-800'>
      <div className='flex items-start gap-3'>
        <AlertTriangleIcon className='h-5 w-5 text-amber-500 mt-0.5' />
        <p className='text-sm text-amber-700 dark:text-amber-300'>
          <Trans>
            Anyone with a signed offer can take it, and the site could pass it
            on. Only approve if you trust this site with offers you meant for
            someone else.
          </Trans>
        </p>
      </div>
    </div>
  );
}

function ShareOffersDialog({
  params,
}: CommandDialogProps<'chia_getAllOffers'>) {
  const limit = params?.limit ?? OFFERS_PAGE.default;
  const first = (params?.offset ?? 0) + 1;
  const statuses = {
    pending: t`Pending`,
    active: t`Active`,
    completed: t`Completed`,
    cancelled: t`Cancelled`,
    expired: t`Expired`,
  };
  const kinds = { normal: t`Normal`, partial: t`Partial` };

  return (
    <div className='space-y-4 p-4'>
      <ShareOfferDataWarning />
      <p className='text-sm text-muted-foreground'>
        <Trans>
          The site wants the signed offers of up to {limit} of your offers,
          starting from offer {first}.
        </Trans>
      </p>
      {(params?.status || params?.kind) && (
        <p className='text-sm text-muted-foreground'>
          <Trans>Only offers that are:</Trans>{' '}
          {[
            params.status && statuses[params.status],
            params.kind && kinds[params.kind],
          ]
            .filter(Boolean)
            .join(', ')}
        </p>
      )}
    </div>
  );
}

function ShareOfferDialog({
  params,
}: CommandDialogProps<'chia_getOfferRecord'>) {
  return (
    <div className='space-y-4 p-4'>
      <ShareOfferDataWarning />
      <p className='text-sm text-muted-foreground'>
        <Trans>The site wants the signed offer with this ID:</Trans>
      </p>
      <p className='font-mono text-xs break-all'>{params.id}</p>
    </div>
  );
}

function AddContactDialog({ params }: CommandDialogProps<'chia_addContact'>) {
  return (
    <div className='space-y-4 p-4'>
      <div className='rounded-lg bg-amber-50 dark:bg-amber-950 p-4 border border-amber-200 dark:border-amber-800'>
        <div className='flex items-start gap-3'>
          <AlertTriangleIcon className='h-5 w-5 text-amber-500 mt-0.5' />
          <p className='text-sm text-amber-700 dark:text-amber-300'>
            <Trans>
              The site chose this name. Only save it if you know this recipient
              belongs to who the name says, since the contact will be offered
              when you pick a recipient.
            </Trans>
          </p>
        </div>
      </div>
      <div>
        <div className='font-medium'>
          <Trans>Name</Trans>
        </div>
        <div className='text-sm text-muted-foreground wrap-break-word'>
          {params.name}
        </div>
      </div>
      <div>
        <div className='font-medium'>
          <Trans>Recipient</Trans>
        </div>
        <div className='text-sm text-muted-foreground font-mono break-all'>
          {params.recipient}
        </div>
        {xchandlesEnabled && (
          <HandleResolution value={params.recipient ?? ''} />
        )}
      </div>
      {params.note && (
        <div>
          <div className='font-medium'>
            <Trans>Note</Trans>
          </div>
          <div className='text-sm text-muted-foreground wrap-break-word'>
            {params.note}
          </div>
        </div>
      )}
    </div>
  );
}

function DefaultCommandDialog({ params }: { params: unknown }) {
  return (
    <div className='p-4'>
      <div className='text-sm text-muted-foreground'>Command parameters:</div>
      <pre className='mt-2 rounded bg-muted p-4 overflow-auto'>
        <code className='text-xs'>{JSON.stringify(params, null, 2)}</code>
      </pre>
    </div>
  );
}

const COMMAND_COMPONENTS: {
  [K in WalletConnectCommand]?: (
    props: CommandDialogProps<K>,
  ) => React.JSX.Element;
} = {
  chip0002_signCoinSpends: SignCoinSpendsDialog,
  chip0002_signMessage: SignMessageDialog,
  chia_takeOffer: TakeOfferDialog,
  chia_createOffer: CreateOfferDialog,
  chia_createPartialOffer: CreatePartialOfferDialog,
  chia_importOffer: ImportOfferDialog,
  chia_cancelOffer: CancelOfferDialog,
  chia_send: SendDialog,
  chia_signMessageByAddress: SignMessageByAddressDialog,
  chia_updateCat: UpdateCatDialog,
  chia_getContacts: GetContactsDialog,
  chia_getAllOffers: ShareOffersDialog,
  chia_getOfferRecord: ShareOfferDialog,
  chia_addContact: AddContactDialog,
};

const COMMANDS_WITH_FEE = new Set<string>([
  'chia_send',
  'chia_createOffer',
  'chia_createPartialOffer',
  'chia_cancelOffer',
  'chia_takeOffer',
  // 'chia_bulkMintNfts',  // not implemented yet, but will require fee override support when it is
]);

const COMMAND_METADATA: Partial<
  Record<
    WalletConnectCommand,
    {
      title: string;
      description: string;
    }
  >
> = {
  chip0002_signCoinSpends: {
    title: 'Sign Transaction',
    description: 'Review and approve the transaction details below',
  },
  chip0002_signMessage: {
    title: 'Sign Message',
    description: 'Sign a message with your private key',
  },
  chia_takeOffer: {
    title: 'Accept Offer',
    description: 'Review and accept the offer',
  },
  chia_createOffer: {
    title: 'Create Offer',
    description: 'Review and create the offer',
  },
  chia_createPartialOffer: {
    title: 'Create Partial Offer',
    description: 'Review the offer, which locks the offered amount on chain',
  },
  chia_importOffer: {
    title: 'Import Offer',
    description: 'A site wants to save this offer in your wallet',
  },
  chia_cancelOffer: {
    title: 'Cancel Offer',
    description: 'Review and cancel the offer',
  },
  chia_signMessageByAddress: {
    title: 'Sign Message',
    description: "Sign a message with your address's private key",
  },
  chia_updateCat: {
    title: 'Update Token',
    description: 'A site suggests how this token is shown in your wallet',
  },
  chia_getAllOffers: {
    title: 'Share Offers',
    description: 'A site wants a copy of your signed offers',
  },
  chia_getOfferRecord: {
    title: 'Share Offer',
    description: 'A site wants a copy of your signed offer',
  },
  chia_getContacts: {
    title: 'Share Address Book',
    description: 'A site wants to read your contacts',
  },
  chia_addContact: {
    title: 'Add Contact',
    description: 'A site suggests a contact for your address book',
  },
};

const OFF_CHAIN_CANCEL_METADATA = {
  title: 'Delete Offer',
  description: 'Review and delete the offer from your wallet',
};

interface ProposalDialogProps {
  pending: PendingProposal;
  approve: () => void;
  reject: () => void;
}

/**
 * Asks the user before a site connects, showing who is asking, the wallet it
 * will connect to and the methods it asked for.
 */
function ProposalDialog({ pending, approve, reject }: ProposalDialogProps) {
  const { wallet, isVault } = useWallet();
  const { proposal, approval } = pending;
  const metadata = proposal.params.proposer.metadata;
  const verified = proposal.verifyContext?.verified;
  const origin = verified?.origin;

  return (
    <Dialog open={true} onOpenChange={(open) => !open && reject()}>
      <DialogContent className='max-w-xl'>
        <DialogHeader>
          <DialogTitle>
            <Trans>Connect to a Site</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Only connect if you trust this site and opened the connection
              yourself.
            </Trans>
          </DialogDescription>
        </DialogHeader>

        <div className='max-h-[60vh] overflow-y-auto space-y-4 p-1'>
          {verified?.isScam ? (
            <ProposalWarning>
              <Trans>WalletConnect reports this site as a scam.</Trans>
            </ProposalWarning>
          ) : verified?.validation === 'INVALID' ? (
            <ProposalWarning>
              <Trans>
                The site&apos;s address doesn&apos;t match the domain it claims
                to be. It was opened from{' '}
                <span className='font-mono break-all'>{origin}</span>.
              </Trans>
            </ProposalWarning>
          ) : null}

          <div>
            <div className='font-medium'>
              <Trans>Site</Trans>
            </div>
            <div className='text-sm text-muted-foreground wrap-break-word'>
              {siteName(metadata) ?? <Trans>Unnamed site</Trans>}
            </div>
            <div className='text-sm text-muted-foreground font-mono break-all'>
              {metadata.url}
            </div>
            {verified?.validation === 'VALID' && !verified.isScam ? (
              <div className='text-xs text-muted-foreground mt-1'>
                <Trans>WalletConnect verified this address.</Trans>
              </div>
            ) : verified?.validation !== 'INVALID' ? (
              <div className='text-xs text-muted-foreground mt-1'>
                <Trans>
                  WalletConnect couldn&apos;t verify this address, so the site
                  may not be what it says.
                </Trans>
              </div>
            ) : null}
          </div>

          <div>
            <div className='font-medium'>
              <Trans>Wallet</Trans>
            </div>
            <div className='text-sm text-muted-foreground wrap-break-word'>
              {wallet ? `${wallet.name} (${wallet.fingerprint})` : t`None`}
            </div>
            <div className='text-xs text-muted-foreground mt-1'>
              <Trans>
                The site can only use this wallet. If you switch wallets or
                networks, it can&apos;t reach the other one.
              </Trans>
            </div>
            {isVault && (
              <p className='tone-warning mt-2 rounded-md border px-3 py-2 text-sm'>
                <Trans>Some apps don&apos;t support vaults yet.</Trans>
              </p>
            )}
          </div>

          <div>
            <div className='font-medium'>
              <Trans>Requests It May Make</Trans>
            </div>
            <div className='text-xs text-muted-foreground mb-2'>
              <Trans>
                Some, such as reading your addresses, balances, coins, and NFTs,
                are answered without asking you. Signing, sending, and offers
                always ask.
              </Trans>
            </div>
            {approval.methods.length > 0 ? (
              <ul className='text-xs font-mono text-muted-foreground space-y-0.5'>
                {approval.methods.map((method) => (
                  <li key={method}>{method}</li>
                ))}
              </ul>
            ) : (
              <div className='text-sm text-muted-foreground'>
                <Trans>None</Trans>
              </div>
            )}
          </div>
        </div>

        <DialogFooter>
          <Button variant='outline' onClick={reject}>
            <Trans>Reject</Trans>
          </Button>
          <Button onClick={approve} disabled={!wallet}>
            <Trans>Connect</Trans>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ProposalWarning({ children }: { children: ReactNode }) {
  return (
    <div className='rounded-lg bg-red-50 dark:bg-red-950 p-4 border border-red-200 dark:border-red-800'>
      <div className='flex items-start gap-3'>
        <AlertTriangleIcon className='h-5 w-5 text-red-500 mt-0.5 shrink-0' />
        <p className='text-sm text-red-700 dark:text-red-300'>{children}</p>
      </div>
    </div>
  );
}

function RequestDialog({
  request,
  approve,
  reject,
  signClient,
}: RequestDialogProps) {
  const [isApproving, setIsApproving] = useState(false);
  const [feeOverride, setFeeOverride] = useState<string | null>(null);
  const [paramOverrides, setParamOverrides] = useState<Record<
    string,
    unknown
  > | null>(null);
  const [isReady, setIsReady] = useState(true);
  const { wallet, isVault } = useWallet();
  const { vault } = useVault();
  const changeParams = useCallback(
    (overrides: Record<string, unknown>) =>
      setParamOverrides((previous) => ({ ...previous, ...overrides })),
    [],
  );
  const method = request.params.request.method as WalletConnectCommand;
  const params = request.params.request.params;
  const commandInfo = walletConnectCommands[method];
  const peerMetadata = signClient?.session.get(request.topic)?.peer.metadata;

  const site = siteName(peerMetadata) ?? t`An unnamed site`;
  const walletName = wallet?.name ?? t`your wallet`;

  // The component is selected by `method`, so its params always match `parsedParams`.
  const CommandComponent = (COMMAND_COMPONENTS[method] ??
    DefaultCommandDialog) as (
    props: CommandDialogProps<WalletConnectCommand>,
  ) => React.JSX.Element;

  const parsedParams = useMemo(
    () => commandInfo.paramsType.parse(params),
    [params, commandInfo],
  );

  // Deleting an offer locally doesn't create a transaction, so there's no fee.
  const isOffChainCancel =
    method === 'chia_cancelOffer' &&
    (parsedParams as Params<'chia_cancelOffer'>).offChain === true;

  const hasFee = COMMANDS_WITH_FEE.has(method) && !isOffChainCancel;

  const metadata = (isOffChainCancel
    ? OFF_CHAIN_CANCEL_METADATA
    : COMMAND_METADATA[method]) ?? {
    title: 'WalletConnect Request',
    description: `Would you like to authorize the "${method.split('_').slice(1).join(' ')}" request?`,
  };

  // Keep this wallet decision outside the site's parameters. Capture it on click,
  // before checking the session or asking for biometric authentication.
  const reserveCoins =
    method === 'chia_createOffer' &&
    !!vault?.offer_mode &&
    vault.offer_mode !== 'normal';
  const splitFee =
    method === 'chia_createOffer'
      ? ((parsedParams as Params<'chia_createOffer'>).preSplitFee ??
        (reserveCoins ? 0 : undefined))
      : undefined;
  const approveWithFee = useCallback(async () => {
    const hasFeeOverride = feeOverride !== null && hasFee;

    if (hasFeeOverride || paramOverrides !== null) {
      const modifiedRequest = {
        ...request,
        params: {
          ...request.params,
          request: {
            ...request.params.request,
            params: {
              ...request.params.request.params,
              ...paramOverrides,
              ...(hasFeeOverride ? { fee: feeOverride } : {}),
            },
          },
        },
      };
      await approve(modifiedRequest, reserveCoins);
    } else {
      await approve(request, reserveCoins);
    }
  }, [request, approve, feeOverride, hasFee, paramOverrides, reserveCoins]);

  if (!requiresApproval(method, parsedParams)) {
    return null;
  }

  return (
    <Dialog open={true} onOpenChange={(open) => !open && reject(request)}>
      <DialogContent
        className={
          splitFee !== undefined
            ? 'md:max-w-2xl flex flex-col overflow-y-auto p-4 sm:p-6 [&>*]:shrink-0'
            : 'md:max-w-2xl flex flex-col overflow-hidden p-4 sm:p-6'
        }
      >
        <DialogHeader>
          <DialogTitle>{metadata.title}</DialogTitle>
          <DialogDescription>{metadata.description}</DialogDescription>
          {peerMetadata && (
            <p className='text-sm wrap-anywhere'>
              <Trans>
                <bdi className='font-bold'>{site}</bdi> is asking{' '}
                <bdi className='font-bold'>{walletName}</bdi> to approve this.
              </Trans>
            </p>
          )}
        </DialogHeader>

        <div
          className={
            splitFee !== undefined
              ? undefined
              : 'min-h-0 flex-1 overflow-y-auto'
          }
        >
          {CommandComponent && (
            <CommandComponent
              params={parsedParams ?? {}}
              feeMojos={hasFee ? feeOverride : undefined}
              onParamsChange={changeParams}
              onReadyChange={setIsReady}
            />
          )}
        </div>

        {hasFee && (
          <div className='border-t pt-3'>
            {splitFee !== undefined && (
              <PreSplitNote fee={splitFee} reserveCoins={reserveCoins} />
            )}
            <EditableFee
              label={splitFee !== undefined ? t`Offer fee` : undefined}
              suggestedFeeMojos={
                (parsedParams as { fee?: string | number }).fee
              }
              onFeeChange={setFeeOverride}
            />
          </div>
        )}

        <ActionBar>
          <DialogClose asChild>
            <Button variant='outline' onClick={() => reject(request)}>
              <Trans>Reject</Trans>
            </Button>
          </DialogClose>
          <LoadingButton
            loading={isApproving}
            loadingText={t`Approving`}
            disabled={
              !isReady ||
              (method === 'chia_createOffer' && isVault && !vault?.offer_mode)
            }
            onClick={async () => {
              setIsApproving(true);
              try {
                await approveWithFee();
              } finally {
                setIsApproving(false);
              }
            }}
          >
            <Trans>Approve</Trans>
          </LoadingButton>
        </ActionBar>
      </DialogContent>
    </Dialog>
  );
}
