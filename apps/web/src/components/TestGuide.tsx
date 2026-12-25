import type { ReactNode } from 'react';
import { linkTo } from '../tabs';

/** The smallest hedge for the shortest time, at a premium for which our bot takes the other side. */
const FIRST_HEDGE = linkTo('auction', { tenor: '1D', side: 'short', lots: '1', premium: '30' });
const FAUCET = 'https://tbch.googol.cash/';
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
export function TestGuide({ hasOptions, onOpenWallet }: { hasOptions: boolean; onOpenWallet: () => void }) {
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
            <a className="btn btn-sm" href={FAUCET} {...away}>
              Open the faucet
            </a>
          }
        >
          The faucet gives enough for an option. A hedge of 10 USD locks about 0.06 BCH, so ask whoever sent you this
          link for more.
        </Step>
        <Step
          title="Trade in the auction"
          action={
            <a className="btn btn-sm" href={FIRST_HEDGE}>
              Open the auction
            </a>
          }
        >
          Hold 10 USD of BCH at its dollar value for a day. The form is filled in: sign the order, open the contract and
          follow its two steps. It pays out by itself a day later.
        </Step>
        <Step
          title="Make an offer on the chain"
          action={
            <a className="btn btn-sm" href="#offers">
              Open the offers
            </a>
          }
        >
          Lock your side of a hedge in one transaction. Somebody else can fill it at any time, and until then you can
          take it back.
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
