import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';

export function approvalTitle(kind: RustBridgeApprovalRequest['kind']) {
  switch (kind) {
    case 'sendXch':
      return 'Approve XCH transaction';
    case 'getSecretKey':
      return 'Approve secret key access';
    case 'signCoinSpends':
      return 'Approve coin-spend signatures';
    case 'createPartialOffer':
      return 'Approve partial offer';
    case 'createOffer':
      return 'Approve offer';
    case 'signMessage':
      return 'Approve message signature';
    case 'openExternalUrl':
      return 'Approve external link';
    case 'capabilityGrant':
      return 'Approve permission grant';
    case 'networkWhitelistGrant':
      return 'Approve network access';
    case 'permissionGrants':
      return 'Approve permissions';
  }
}
