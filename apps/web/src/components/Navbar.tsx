import { Wallet, ShieldCheck } from 'lucide-react';
import type { OracleRelayStatusDto } from '../types';
import type { OracleWithTick } from '../api';
import { fileOfPage } from '../server';
import type { PageTab } from '../tabs';

export interface UserIdentity {
  address: string;
  publicKey: string;
  label: string;
  /** How the identity was set: a paired WizardConnect wallet, typed in, or a browser test key. */
  source: 'wizardconnect' | 'manual' | 'test';
}

interface NavbarProps {
  activeTab: PageTab;
  hasOptions: boolean;
  onNavigate: (tab: PageTab) => void;
  oracles: OracleWithTick[];
  oracleStatus: OracleRelayStatusDto | null;
  identity: UserIdentity | null;
  onOpenWallet: () => void;
}

export function Navbar({
  activeTab,
  hasOptions,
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

  const tabs: Array<{ id: PageTab; label: string }> = [
    { id: 'home', label: 'Home' },
    { id: 'market', label: 'Market' },
    { id: 'trade', label: 'Trade' },
    { id: 'auction', label: 'Auction' },
    { id: 'offers', label: 'On-chain offers' },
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
          <span className="pill mono" title={sourceLabel}>
            {usdPrice !== undefined && <span className="dot-live" />}
            {usdPrice !== undefined ? `BCH $${usdPrice.toFixed(2)}` : 'No price yet'}
          </span>

          <button
            type="button"
            className="btn btn-sm"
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
