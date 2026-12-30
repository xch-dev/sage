import { OfferSummary } from '@/bindings';
import {
  defaultQuoteIsRequested,
  formatQuote,
  quoteFor,
  summarySwap,
  SwapPrice,
} from '@/lib/offerPrice';
import { cn } from '@/lib/utils';
import { t } from '@lingui/core/macro';
import { ArrowLeftRight } from 'lucide-react';
import { useState } from 'react';

export interface SwapPriceLabelProps {
  swap: SwapPrice;
  /** Adds a button that shows the price the other way round. */
  flippable?: boolean;
  /** Which way round to show the price first, rather than the default. */
  quoteIsRequested?: boolean;
  className?: string;
}

/** The price of a token swap, such as 1.2 XCH per USDC. */
export function SwapPriceLabel({
  swap,
  flippable = false,
  quoteIsRequested: initialQuoteIsRequested,
  className,
}: SwapPriceLabelProps) {
  const [quoteIsRequested, setQuoteIsRequested] = useState(
    () =>
      initialQuoteIsRequested ?? defaultQuoteIsRequested(swap.offered.assetId),
  );
  const text = formatQuote(quoteFor(swap, quoteIsRequested));

  if (!flippable) {
    return (
      <span className={cn('truncate', className)} title={text}>
        {text}
      </span>
    );
  }

  return (
    <button
      type='button'
      className={cn(
        'inline-flex min-w-0 items-center gap-1.5 rounded-sm hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        className,
      )}
      onClick={(e) => {
        e.stopPropagation();
        setQuoteIsRequested(!quoteIsRequested);
      }}
      title={t`Show the price the other way round`}
    >
      <span className='text-left [overflow-wrap:anywhere]'>{text}</span>
      <ArrowLeftRight
        className='h-3 w-3 shrink-0 text-muted-foreground'
        aria-hidden='true'
      />
    </button>
  );
}

export interface OfferPriceProps extends Omit<SwapPriceLabelProps, 'swap'> {
  summary: Pick<OfferSummary, 'maker' | 'taker'> &
    Partial<Pick<OfferSummary, 'partial'>>;
}

/** The price of an offer, if it trades one token for another. */
export function OfferPrice({ summary, ...props }: OfferPriceProps) {
  const swap = summarySwap(summary, t`Unknown`);
  return swap && <SwapPriceLabel swap={swap} {...props} />;
}
