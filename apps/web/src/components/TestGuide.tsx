import type { ReactNode } from 'react';
import { linkTo } from '../tabs';
import { TestCoins } from './TestCoins';

/** The smallest hedge for the shortest time, at a premium for which our bot takes the other side. */
const FIRST_HEDGE = linkTo('auction', { tenor: '1D', side: 'short', lots: '1', premium: '30' });
export const PROBLEMS = 'https://github.com/CyberAshven/optn-hedge/issues/new';

function Step({ title, action, children }: { title: string; action: ReactNode; children: ReactNode }) {
  return (
    <li className="card-subtle guide-step">
      <h4>{title}</h4>
      <p className="muted">{children}</p>
      {action}
    </li>
  );
}

const away = { target: '_blank', rel: 'noreferrer' } as const;

/** What a tester can do here, from the first coin to the report of a problem. */
export function TestGuide({
  hasOptions,
  hasOnchainOffers,
  testAddress,
  onOpenWallet,
}: {
  hasOptions: boolean;
  hasOnchainOffers: boolean;
  /** Where a connected wallet gets its test coins. */
  testAddress: string | null;
  onOpenWallet: () => void;
}) {
  return (
    <section style={{ marginTop: 10, marginBottom: 34 }}>
      <h2 style={{ marginBottom: 4 }}>Try it with test coins</h2>
      <p className="muted" style={{ marginTop: 4 }}>
        Coins of chipnet are free and worth nothing, so you can try everything.
      </p>
      <ol className="grid-3 guide">
        <Step
          title="Connect a wallet"
          action={
            <button type="button" className="btn btn-sm btn-primary" onClick={onOpenWallet}>
              Connect Wallet
            </button>
          }
        >
          Paytaca or Selene on your phone, set to chipnet. Open this page on a computer and scan the code.
        </Step>
        <Step
          title="Get test coins"
          action={
            testAddress ? (
              <TestCoins address={testAddress} network="chipnet" />
            ) : (
              <button type="button" className="btn btn-sm" onClick={onOpenWallet}>
                Connect a wallet first
              </button>
            )
          }
        >
          Half a coin in a few seconds, once a day for each address.
        </Step>
        <Step
          title="Trade in the auction"
          action={
            <a className="btn btn-sm" href={FIRST_HEDGE}>
              Open the auction
            </a>
          }
        >
          Keep 10 USD of BCH at its dollar value for a day. The form is filled in already.
        </Step>
        <Step
          title="Take an offer"
          action={
            <a className="btn btn-sm" href="#orderbook">
              Open the order book
            </a>
          }
        >
          Our bot always has some there. The shortest contract ends after two hours.
        </Step>
        {hasOnchainOffers && (
          <Step
            title="Offer on the chain"
            action={
              <a className="btn btn-sm" href="#offers">
                Open the offers
              </a>
            }
          >
            Lock your side once. Somebody fills it while you are away, or you take it back.
          </Step>
        )}
        {hasOptions && (
          <Step
            title="Buy an option"
            action={
              <a className="btn btn-sm" href="#options">
                Open the options
              </a>
            }
          >
            The right to sell BCH at a fixed price. Free test dollars are at the top of that page.
          </Step>
        )}
      </ol>
      <p className="muted">
        Something went wrong, or was hard to understand?{' '}
        <a href={PROBLEMS} {...away}>
          Tell us what you did and when
        </a>
        , best with a picture.
      </p>
    </section>
  );
}
