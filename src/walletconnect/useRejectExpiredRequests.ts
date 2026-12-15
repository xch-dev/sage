import { RefObject, useEffect } from 'react';
import { requestError } from './errors';
import { expiredOfferError, isExpiredRequest } from './expiry';

export interface QueuedRequest {
  id: number;
  topic: string;
  params: { request: { method: string; params: unknown } };
}

export interface RequestResponder {
  respond(args: {
    topic: string;
    response: {
      id: number;
      jsonrpc: string;
      error: ReturnType<typeof requestError>;
    };
  }): Promise<void>;
}

/**
 * An offer can expire while its request waits behind another prompt. Each
 * time the queue changes, such requests are answered with an "expired" error
 * and taken out of it, so the next request is shown instead of one that can't
 * be approved.
 *
 * Requests in `answering` are left alone: the user is approving or rejecting
 * them, which answers them, and the handlers check the expiry again.
 */
export function useRejectExpiredRequests<R extends QueuedRequest>(
  pendingRequests: R[],
  updatePending: (update: (pending: R[]) => R[]) => void,
  responder: RequestResponder | null | undefined,
  answering: RefObject<Set<number>>,
) {
  useEffect(() => {
    // Without a client the requests can't be answered, so they stay queued.
    if (!responder) return;

    const expired = pendingRequests.filter(
      (request) =>
        !answering.current.has(request.id) &&
        isExpiredRequest(
          request.params.request.method,
          request.params.request.params,
        ),
    );
    if (expired.length === 0) return;

    const expiredIds = new Set(expired.map((request) => request.id));
    updatePending((requests) =>
      requests.filter((request) => !expiredIds.has(request.id)),
    );

    const error = requestError(expiredOfferError());

    for (const request of expired) {
      responder
        .respond({
          topic: request.topic,
          response: { id: request.id, jsonrpc: '2.0', error },
        })
        .catch((err) =>
          console.error('WalletConnect expired request response failed:', err),
        );
    }
  }, [pendingRequests, updatePending, responder, answering]);
}
