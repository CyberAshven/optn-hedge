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
  testAddress,
  onOpenWallet,
}: {
  hasOptions: boolean;
  /** Where a connected wallet gets its test coins. */
  testAddress: string | null;
  onOpenWallet: () => void;
}) {
  return (
    <section style={{ marginTop: 10, marginBottom: 34 }}>
      <h2 style={{ marginBottom: 4 }}>Try it with test coins</h2>
      <p className="muted" style={{ marginTop: 4 }}>
        This site runs on chipnet, the test network of Bitcoin Cash. Coins there are free and worth nothing, so you can
        try everything.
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
          Open this page on a computer, switch Paytaca or Selene on your phone to chipnet, and scan the code.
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
          They arrive a few seconds after you ask, and are enough for several trades. Each address gets some once a day.
        </Step>
        <Step
          title="Trade in the auction"
          action={
            <a className="btn btn-sm" href={FIRST_HEDGE}>
              Open the auction
            </a>
          }
        >
          Hold 10 USD of BCH at its dollar value for a day. The form is filled in: sign the order and wait for the next
          price, a minute at most. Then the page asks you to fund the contract. It pays out by itself a day later, or
          earlier if you propose that on the Contracts page: the bot agrees to the price of now.
        </Step>
        <Step
          title="Take an offer from the order book"
          action={
            <a className="btn btn-sm" href="#orderbook">
              Open the order book
            </a>
          }
        >
          Here the maker chooses all terms. Our bot always has some offers there, also for two hours only, so you can see
          a contract from its start to the payout. Or post one of your own: the bot takes it if it does not cost more.
        </Step>
        <Step
          title="Make or fill an offer on the chain"
          action={
            <a className="btn btn-sm" href="#offers">
              Open the offers
            </a>
          }
        >
          Lock your side of a hedge in one transaction. Somebody else can fill it at any time, also while you are away,
          and until then you can take it back.
        </Step>
        {hasOptions && (
          <Step
            title="Buy an option"
            action={
              <a className="btn btn-sm" href="#options">
                Open the options
              </a>
            }
          >
            Get free test dollars at the top of that page. Then buy the right to sell BCH at a fixed price. For 0.05 BCH
            and a week it costs about 0.003 BCH.
          </Step>
        )}
        <Step
          title="Tell us what went wrong"
          action={
            <a className="btn btn-sm" href={PROBLEMS} {...away}>
              Report a problem
            </a>
          }
        >
          Write down what you did and at what time, and add a picture of the page. What was hard to understand helps us
          too.
        </Step>
      </ol>
    </section>
  );
}
