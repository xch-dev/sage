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

/** Handles `sage:` links, asking before one from outside Sage opens. */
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
            <div className='space-y-2 break-words'>
              <p>
                <LinkRequest link={linkToConfirm} />
              </p>
              <p>
                <Trans>
                  Anything you haven&apos;t finished on this page will be lost.
                </Trans>
              </p>
            </div>
          </DialogDescription>
        </DialogHeader>
        <DialogFooter className='gap-2'>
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

function LinkRequest({ link }: { link: DeepLink }) {
  switch (link.action) {
    case 'send':
      return (
        <Trans>
          A link from outside Sage wants to fill in a payment. You can check it
          before sending anything.
        </Trans>
      );
    case 'take_offer':
      return (
        <Trans>
          A link from outside Sage wants to show you an offer. Sage may load
          images from addresses the offer&apos;s maker chose, which can reveal
          your IP address to them.
        </Trans>
      );
    case 'install_app': {
      const { url } = link;
      return (
        <Trans>
          A link from outside Sage wants to install the app at {url}. You can
          review it before installing anything.
        </Trans>
      );
    }
  }
}
