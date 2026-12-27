import type { RustBridgeApprovalRequest } from 'sage-system-app-sdk';

interface Props {
  approval: Extract<RustBridgeApprovalRequest, { kind: 'capabilityGrant' }>;
  appName: string;
}

export function CapabilityGrantApprovalCard({ approval, appName }: Props) {
  const label = approval.definition.label;
  const description = approval.definition.description;

  return (
    <div className='rounded-xl border bg-background/70 p-3'>
      <div className='text-sm font-medium'>{label}</div>

      <div className='mt-1 text-xs text-muted-foreground'>
        {description ?? `${appName} wants access to this permission.`}
      </div>
    </div>
  );
}
