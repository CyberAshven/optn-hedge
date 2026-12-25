import { Wallet, ShieldCheck } from 'lucide-react';
import type { OracleRelayStatusDto } from '../types';
import type { OracleWithTick } from '../api';
import type { Network } from '../core/core';
import { NETWORK_NAMES, addressOn } from '../network';
import { fileOfPage } from '../server';
import type { PageTab } from '../tabs';

export interface UserIdentity {
  address: string;
  publicKey: string;
  label: string;
  /** How the identity was set: a paired WizardConnect wallet, or typed in. */
  source: 'wizardconnect' | 'manual';
}

interface NavbarProps {
  /** `null` before the server has said on which one it is. */
  network: Network | null;
  /** The chosen network has no server, so there are no pages to go to and no wallet to connect. */
  isClosed: boolean;
  activeTab: PageTab;
  hasOptions: boolean;
  hasOnchainOffers: boolean;
  onNavigate: (tab: PageTab) => void;
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
  identity: UserIdentity | null;
  onOpenWallet: () => void;
}

/** The menu for the network. Another choice loads the page anew. */
function NetworkMenu({ network }: { network: Network }) {
  return (
    <select
      className={`select network-menu ${network}`}
      aria-label="Network"
      value={network}
      onChange={({ target }) => window.location.assign(addressOn(target.value as Network, window.location))}
    >
      {Object.entries(NETWORK_NAMES).map(([id, name]) => (
        <option key={id} value={id}>
          {name}
        </option>
      ))}
    </select>
  );
}

export function Navbar({
  network,
  isClosed,
  activeTab,
  hasOptions,
  hasOnchainOffers,
  onNavigate,
  oracles,
  oracleStatus,
  identity,
  onOpenWallet,
}: NavbarProps) {
  const usdOracle = oracles.find((o) => o.unitCode === 'USD');
  const usdPrice = usdOracle?.latestTick?.humanPrice;
  const sourceLabel =
    oracleStatus?.activeSource === 'primary'
      ? 'Oracle price, from the first relay'
      : oracleStatus?.activeSource === 'fallback'
        ? 'Oracle price, from the fallback relay'
        : 'Oracle price';

  const tabs: Array<{ id: PageTab; label: string }> = isClosed ? [] : [
    { id: 'home', label: 'Home' },
    { id: 'market', label: 'Market' },
    { id: 'trade', label: 'Trade' },
    { id: 'auction', label: 'Auction' },
    ...(hasOnchainOffers ? [{ id: 'offers' as const, label: 'On-chain offers' }] : []),
    { id: 'orderbook', label: 'Orderbook' },
    { id: 'contracts', label: 'Contracts' },
    ...(hasOptions ? [{ id: 'options' as const, label: 'Options (no oracle)' }] : []),
    { id: 'docs', label: 'Docs & Audit' },
  ];

  return (
    <header className="navbar">
      <div className="container navbar-inner">
        <div
          className="brand"
          role="button"
          tabIndex={0}
          onClick={() => onNavigate('home')}
          onKeyDown={(e) => {
            if (e.key === 'Enter') onNavigate('home');
          }}
        >
          <img src={fileOfPage('optn-hedge-logo.svg')} alt="OPTN Hedge" />
          <span>OPTN Hedge</span>
          <span className="brand-badge">OPTN LABS</span>
        </div>

        <nav className="nav-links" aria-label="Primary Navigation">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              className={`nav-btn ${activeTab === tab.id ? 'active' : ''}`}
              onClick={() => onNavigate(tab.id)}
            >
              {tab.label}
            </button>
          ))}
        </nav>

        <div className="nav-right">
          {network && <NetworkMenu network={network} />}
          <span className="pill mono" title={sourceLabel} hidden={isClosed}>
            {usdPrice !== undefined && <span className="dot-live" />}
            {usdPrice !== undefined ? `BCH $${usdPrice.toFixed(2)}` : 'No price yet'}
          </span>

          <button
            type="button"
            className="btn btn-sm"
            hidden={isClosed}
            onClick={onOpenWallet}
          >
            {identity ? (
              <>
                <ShieldCheck size={16} color="#26de81" />
                <span className="mono">
                  {identity.address.replace(/^(bitcoincash|bchtest):/, '').slice(0, 8)}...
                </span>
              </>
            ) : (
              <>
                <Wallet size={16} />
                <span>Connect Wallet</span>
              </>
            )}
          </button>
        </div>
      </div>
    </header>
  );
}
