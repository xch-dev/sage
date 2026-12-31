import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { usePromptTurn } from '@/contexts/PromptTurnContext';
import { useDeepLink } from '@/hooks/useDeepLink';
import { DeepLink } from '@/lib/deepLink';
import { Trans } from '@lingui/react/macro';

/** Handles `sage:` links, asking before opening one the user may not expect. */
export function DeepLinks() {
  const { linkToConfirm, confirmLink, dismissLink } = useDeepLink();
  const hasTurn = usePromptTurn(
    'link',
    linkToConfirm && JSON.stringify(linkToConfirm),
  );
  if (!linkToConfirm || !hasTurn) return null;

  return (
    <Dialog open onOpenChange={(open) => !open && dismissLink()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>
            <Trans>Open this link?</Trans>
          </DialogTitle>
          <DialogDescription asChild>
            <div className='space-y-2'>
              <p>
                <LinkRequest link={linkToConfirm} />
              </p>
              {linkToConfirm.action !== 'connect' && (
                <>
                  <p className='line-clamp-3 break-all font-mono text-xs text-foreground'>
                    {linkTarget(linkToConfirm)}
                  </p>
                  <p>
                    <Trans>
                      Anything you haven&apos;t finished on this page will be
                      lost.
                    </Trans>
                  </p>
                </>
              )}
            </div>
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          {/* First, so that it has focus and a stray Enter doesn't open the link */}
          <Button variant='outline' onClick={dismissLink}>
            <Trans>Cancel</Trans>
          </Button>
          <Button onClick={confirmLink}>
            <Trans>Open</Trans>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** What tells one link from another, so the user knows which one they agree to. */
function linkTarget(link: Exclude<DeepLink, { action: 'connect' }>) {
  switch (link.action) {
    case 'send':
      return link.address;
    case 'take_offer':
      return link.offer;
    case 'install_app':
      return link.url;
  }
}

function LinkRequest({ link }: { link: DeepLink }) {
  switch (link.action) {
    case 'send':
      return (
        <Trans>
          This link fills in a payment to the address below. You can check it
          before sending anything.
        </Trans>
      );
    case 'take_offer':
      return (
        <Trans>
          This link shows you the offer below. Sage may load images from
          addresses the offer&apos;s maker chose, which can reveal your IP
          address to them.
        </Trans>
      );
    case 'install_app':
      return (
        <Trans>
          This link installs the app below. You can review it before installing
          anything.
        </Trans>
      );
    case 'connect':
      return (
        <Trans>
          This link asks to connect a site to your wallet through WalletConnect.
          Sage doesn&apos;t know which site yet. If you open it, you&apos;ll see
          who is asking and can still refuse. Only open it if you just chose to
          connect Sage to a site.
        </Trans>
      );
  }
}
