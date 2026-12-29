import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';
import { CapabilityGrantApprovalCard } from './CapabilityGrantApprovalCard';
import { CreateOfferApprovalCard } from './CreateOfferApprovalCard';
import { CreatePartialOfferApprovalCard } from './CreatePartialOfferApprovalCard';
import { GetSecretKeyApprovalCard } from './GetSecretKeyApprovalCard';
import { NetworkWhitelistGrantApprovalCard } from './NetworkWhitelistGrantApprovalCard';
import { OpenExternalUrlApprovalCard } from './OpenExternalUrlApprovalCard';
import { PermissionGrantsApprovalCard } from './PermissionGrantsApprovalCard';
import { SendXchApprovalCard } from './SendXchApprovalCard';
import { SignCoinSpendsApprovalCard } from './SignCoinSpendsApprovalCard';
import { SignMessageApprovalCard } from './SignMessageApprovalCard';

interface Props {
  approval: RustBridgeApprovalRequest;
  appName: string;
  working: boolean;
  feeInput: string;
  onFeeInputChange: (value: string) => void;
  handleChangeAcknowledged: boolean;
  onHandleChangeAcknowledgedChange: (value: boolean) => void;
  /** Labels text the caller wrote, when it isn't clear that Sage didn't. */
  callerTextLabel?: string;
}

export function ApprovalBody({
  approval,
  appName,
  working,
  feeInput,
  onFeeInputChange,
  handleChangeAcknowledged,
  onHandleChangeAcknowledgedChange,
  callerTextLabel,
}: Props) {
  switch (approval.kind) {
    case 'getSecretKey':
      return <GetSecretKeyApprovalCard approval={approval} appName={appName} />;

    case 'sendXch':
      return (
        <SendXchApprovalCard
          approval={approval}
          appName={appName}
          working={working}
          feeInput={feeInput}
          onFeeInputChange={onFeeInputChange}
          handleChangeAcknowledged={handleChangeAcknowledged}
          onHandleChangeAcknowledgedChange={onHandleChangeAcknowledgedChange}
          callerTextLabel={callerTextLabel}
        />
      );

    case 'signCoinSpends':
      return (
        <SignCoinSpendsApprovalCard approval={approval} appName={appName} />
      );

    case 'createOffer':
      return <CreateOfferApprovalCard approval={approval} appName={appName} />;

    case 'createPartialOffer':
      return (
        <CreatePartialOfferApprovalCard approval={approval} appName={appName} />
      );

    case 'signMessage':
      return (
        <SignMessageApprovalCard
          approval={approval}
          appName={appName}
          callerTextLabel={callerTextLabel}
        />
      );

    case 'openExternalUrl':
      return (
        <OpenExternalUrlApprovalCard approval={approval} appName={appName} />
      );

    case 'capabilityGrant':
      return (
        <CapabilityGrantApprovalCard approval={approval} appName={appName} />
      );

    case 'networkWhitelistGrant':
      return (
        <NetworkWhitelistGrantApprovalCard
          approval={approval}
          appName={appName}
        />
      );

    case 'permissionGrants':
      return <PermissionGrantsApprovalCard approval={approval} />;
  }
}
