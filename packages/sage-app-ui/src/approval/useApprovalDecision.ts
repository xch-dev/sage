import type {
  RustBridgeApprovalRequest,
  RustBridgeApprovalResponse,
} from 'sage-system-app-sdk';
import { useState } from 'react';
import { parseXchFee } from './fee';
import { sendXchHandleState } from './handle';

export type ApprovalDecision =
  | { error: string }
  | {
      error: null;
      response: RustBridgeApprovalResponse | undefined;
      handleChangeAcknowledged: boolean;
    };

/**
 * What the user chose in the card for one approval, and whether it can be
 * approved. The fee starts at zero and nothing is acknowledged, whatever was
 * chosen for the approval before it.
 */
export function useApprovalDecision(
  id: string | null,
  approval: RustBridgeApprovalRequest | null,
) {
  const [feeDraft, setFeeDraft] = useState<{ id: string | null; fee: string }>({
    id: null,
    fee: '0',
  });
  // The approval whose changed handle the user acknowledged, if any.
  const [acknowledged, setAcknowledged] = useState<string | null>(null);

  const feeInput = id !== null && feeDraft.id === id ? feeDraft.fee : '0';
  const fee = approval?.kind === 'sendXch' ? parseXchFee(feeInput) : null;
  const handle =
    approval?.kind === 'sendXch' ? sendXchHandleState(approval) : null;
  const handleChangeAcknowledged = id !== null && acknowledged === id;

  function decide(): ApprovalDecision {
    if (
      approval?.kind === 'createPartialOffer' &&
      approval.summary.requestedRevocationAddress !== null
    ) {
      return { error: 'Sage cannot verify payment in a revocable token.' };
    }
    if (approval?.kind !== 'sendXch') {
      return { error: null, response: undefined, handleChangeAcknowledged };
    }
    if (!fee) {
      return { error: 'Enter a valid network fee before approving.' };
    }
    if (handle?.error) {
      return { error: 'The handle could not be verified.' };
    }
    if (handle?.previousAddress && !handleChangeAcknowledged) {
      return { error: 'Confirm the new address before approving.' };
    }
    return {
      error: null,
      response: {
        kind: 'sendXch',
        response: {
          selectedFee: fee.mojos,
          // Sage rejects the send if the handle resolves anywhere else by the
          // time it's submitted.
          confirmedAddress: handle?.address ?? null,
        },
      },
      handleChangeAcknowledged,
    };
  }

  return {
    decide,
    canApprove: approval !== null && decide().error === null,
    inputs: {
      feeInput,
      onFeeInputChange: (fee: string) => setFeeDraft({ id, fee }),
      handleChangeAcknowledged,
      onHandleChangeAcknowledgedChange: (value: boolean) =>
        setAcknowledged(value ? id : null),
    },
  };
}
