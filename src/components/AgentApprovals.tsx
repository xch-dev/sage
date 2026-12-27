import { type AgentApprovalView, commands } from '@/bindings';
import { AgentApprovalDialog } from '@/components/AgentApprovalDialog';
import { usePromptTurn } from '@/contexts/PromptTurnContext';
import { requestAttention } from '@/lib/attention';
import { listen } from '@tauri-apps/api/event';
import { useCallback, useEffect, useRef, useState } from 'react';

const APPROVALS_EVENT = 'agent-approvals-changed';

/** Shows agents' requests one at a time, over any page. */
export function AgentApprovals() {
  const [approvals, setApprovals] = useState<AgentApprovalView[]>([]);
  const latest = useRef(0);
  const wasEmpty = useRef(true);

  const refresh = useCallback(async () => {
    latest.current += 1;
    const request = latest.current;

    try {
      const next = await commands.agentsListApprovals();
      // An answer that arrives late could bring back a request that's gone.
      if (request !== latest.current) return;

      // Only the first request in the queue asks for attention, so an agent
      // can't keep the window flashing.
      if (wasEmpty.current && next.length > 0) requestAttention();
      wasEmpty.current = next.length === 0;
      setApprovals(next);
    } catch (error) {
      console.error("Failed to read agents' requests:", error);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void listen(APPROVALS_EVENT, () => void refresh())
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      })
      .catch((error) =>
        console.error("Failed to listen for agents' requests:", error),
      )
      // After listening, so that nothing arrives unnoticed in between.
      .then(() => {
        if (!cancelled) void refresh();
      });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  const current = approvals[0] ?? null;
  const hasTurn = usePromptTurn('agent', current?.id ?? null);
  if (!current || !hasTurn) return null;

  const send = async (command: Promise<unknown>) => {
    try {
      await command;
    } finally {
      await refresh();
    }
  };

  return (
    <AgentApprovalDialog
      key={current.id}
      approval={current}
      queued={approvals.length - 1}
      approve={({ response, handleChangeAcknowledged }) =>
        send(
          commands.agentsResolveApproval(
            current.id,
            true,
            response ?? null,
            handleChangeAcknowledged,
          ),
        )
      }
      reject={() =>
        send(commands.agentsResolveApproval(current.id, false, null, false))
      }
      pause={() => send(commands.agentsSetPaused(current.agentId, true))}
    />
  );
}
