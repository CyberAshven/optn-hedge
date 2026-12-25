import { AlertTriangle, FileText, Github, Scale, ShieldAlert } from 'lucide-react';
import type { ReactNode } from 'react';
import type { OracleRelayStatusDto } from '../types';
import type { OracleWithTick } from '../api';
import { LIVE_TESTS, LiveTests } from '../components/LiveTests';
import type { Network } from '../core/core';
import { fileOfPage } from '../server';

interface DocsPageProps {
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
  network: Network;
  hasOptions: boolean;
  hasOnchainOffers: boolean;
}

const SOURCE = 'https://github.com/CyberAshven/optn-hedge';

/** The two contracts in the same words, so that they can be compared line by line. The long version is docs/contracts.md. */
const CONTRACTS = [
  {
    name: 'Hedge',
    oracle: 'With an oracle',
    link: '#auction',
    facts: [
      ['Made for', 'Keeping the dollar value of BCH, or leverage'],
      ['Who locks coins', 'Both sides'],
      ['Payout', 'At the price an oracle signs'],
      ['Liquidation', 'At a price limit'],
      ['You rely on', 'The oracle'],
      ['You can lose', 'What you locked'],
    ],
  },
  {
    name: 'Option',
    oracle: 'No oracle',
    link: '#options',
    facts: [
      ['Made for', 'The right to sell or buy BCH at a fixed price'],
      ['Who locks coins', 'Only the writer'],
      ['Payout', 'The two sides swap their coins'],
      ['Liquidation', 'None'],
      ['You rely on', 'The issuer of the dollar token'],
      ['You can lose', 'Holder: the premium. Writer: the gain of the holder'],
    ],
  },
];

const RISKS = [
  { icon: Scale, name: 'You can lose it all', text: 'Leverage loses everything you locked when the price reaches its limit.' },
  { icon: AlertTriangle, name: 'A wrong price stays', text: 'OPTN does not run the oracle and cannot correct what it signs.' },
];
const NEW_CONTRACTS = {
  icon: ShieldAlert,
  name: 'New contracts',
  text: 'On-chain offers and options have had no outside audit yet. Start small.',
};
/** Where the new contracts are left out. */
const NEW_SITE = {
  icon: ShieldAlert,
  name: 'A new site',
  text: 'It has had no outside audit yet, so start small. On-chain offers and options are on chipnet only until theirs.',
};

/** Something to read for those who want to know more. Closed at first. */
function Fold({ name, hint, children }: { name: string; hint: string; children: ReactNode }) {
  return (
    <details className="card fold">
      <summary>
        <strong>{name}</strong>
        <span className="muted">{hint}</span>
      </summary>
      <div className="fold-body">{children}</div>
    </details>
  );
}

function Facts({ facts }: { facts: string[][] }) {
  return (
    <dl className="facts">
      {facts.map(([question, answer]) => (
        <div key={question}>
          <dt>{question}</dt>
          <dd>{answer}</dd>
        </div>
      ))}
    </dl>
  );
}

const newPage = { target: '_blank', rel: 'noreferrer' } as const;
const shortKey = (key: string): string => `${key.slice(0, 8)}…${key.slice(-6)}`;

export function DocsPage({ oracles, oracleStatus, network, hasOptions, hasOnchainOffers }: DocsPageProps) {
  const relay = oracleStatus?.activeSource === 'fallback' ? 'the second relay' : 'the first relay';
  const status = [
    network === 'mainnet' ? 'With real coins' : 'Works on chipnet',
    hasOptions ? 'Works on chipnet, not audited' : 'On chipnet only, until an audit',
  ];
  const risks = [...RISKS, hasOptions || hasOnchainOffers ? NEW_CONTRACTS : NEW_SITE];
  return (
    <div className="docs">
      <div className="docs-top">
        <div>
          <h2>Docs &amp; Audit</h2>
          <p className="muted">Nobody holds your coins but the contract. All code is open.</p>
        </div>
        <div className="docs-links">
          <a className="btn btn-sm" href={fileOfPage('docs/archive/AnyHedge_Whitepaper.pdf')} {...newPage}>
            <FileText size={15} /> Whitepaper
          </a>
          <a
            className="btn btn-sm"
            href={fileOfPage('docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf')}
            {...newPage}
          >
            <FileText size={15} /> Numerical audit
          </a>
          <a className="btn btn-sm" href={SOURCE} {...newPage}>
            <Github size={15} /> Source code
          </a>
        </div>
      </div>

      <div className="docs-pair">
        {CONTRACTS.map(({ name, oracle, link, facts }, index) => (
          <section className="card" key={name}>
            <div className="docs-head">
              <h3>{name}</h3>
              <span className="tag tag-green">{oracle}</span>
            </div>
            <Facts facts={facts} />
            <div className="docs-head">
              {(hasOptions || link !== '#options') && (
                <a className="btn btn-sm btn-primary" href={link}>
                  Try it
                </a>
              )}
              <span className="muted">{status[index]}</span>
            </div>
          </section>
        ))}
      </div>

      <div className="grid-3">
        {risks.map(({ icon: Icon, name, text }) => (
          <div className="card-subtle risk" key={name}>
            <Icon size={18} />
            <div>
              <strong>{name}</strong>
              <p className="muted">{text}</p>
            </div>
          </div>
        ))}
      </div>

      <Fold name="How to open a hedge" hint={hasOnchainOffers ? 'Three ways' : 'Two ways'}>
        <Facts
          facts={[
            ['Auction', 'An order costs nothing. After a match both sides sign once.'],
            ...(hasOnchainOffers
              ? [['On-chain offer', 'You lock your coins once. Anybody can fill the offer, and you can take it back.']]
              : []),
            ['Orderbook', 'You choose all terms. Somebody takes them, and the two of you fund the contract.'],
          ]}
        />
      </Fold>

      <Fold name="What happens at the end" hint="Nothing for you to do">
        <Facts
          facts={[
            ['Hedge', 'Anybody can send the signed price to the contract, and it pays both sides. This site does that.'],
            ...(hasOptions
              ? [['Option', 'Anybody can do the swap for the holder within 12 hours, for a share that starts at nothing. Our bot does that.']]
              : []),
            ['Early', 'Both sides of a hedge can agree to end it at any time.'],
          ]}
        />
      </Fold>

      <Fold name="When something goes wrong" hint="And what to do then">
        <Facts
          facts={[
            ['The oracle is silent', 'A hedge waits until both sides close it early. An option does not need the oracle.'],
            ...(hasOptions
              ? [['Our bot is away', 'Use your option yourself before its end. After 12 hours the coins go back to the writer.']]
              : []),
            ['This site is gone', 'Save the contract file on the Contracts page. The open tool pays the contract out with it.'],
            ...(hasOnchainOffers
              ? [['The price moves', 'An on-chain offer can be filled at any signed price in its range, so keep range and time short.']]
              : []),
          ]}
        />
      </Fold>

      <Fold name="Tested live" hint={`${LIVE_TESTS.length} kinds of trades on chipnet, with their transactions`}>
        <LiveTests />
      </Fold>

      <Fold name="Price oracles" hint={oracleStatus ? `${oracles.length}, read from ${relay}` : `${oracles.length}`}>
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Pair</th>
                <th>Price now</th>
                <th>Size of a contract</th>
                <th>Public key</th>
              </tr>
            </thead>
            <tbody>
              {oracles.map((o) => (
                <tr key={o.publicKey}>
                  <td>
                    <strong>{o.pairLabel}</strong> <span className="muted">{o.unitName}</span>
                  </td>
                  <td className="mono">{o.latestTick?.humanPrice.toLocaleString() ?? 'none yet'}</td>
                  <td className="mono">
                    {(o.minimumNominalUnits / o.attestationScaling).toLocaleString()} to{' '}
                    {(o.maximumNominalUnits / o.attestationScaling).toLocaleString()} {o.unitCode}
                  </td>
                  <td className="mono" title={o.publicKey}>
                    {shortKey(o.publicKey)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Fold>
    </div>
  );
}
