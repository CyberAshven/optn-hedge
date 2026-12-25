import { useCallback, useEffect, useMemo, useState } from 'react';
import type {
  EnrichedP2POffer,
  MatchedContract,
  OraclePriceTick,
  OracleRelayStatusDto,
} from './types';
import { api, type OracleWithTick } from './api';
import { ErrorBoundary } from './components/ErrorBoundary';
import { Navbar, type UserIdentity } from './components/Navbar';
import { WaitingContract } from './components/WaitingContract';
import { WalletModal } from './components/WalletModal';
import type { Network } from './core/core';
import { AuctionPage } from './pages/AuctionPage';
import type { Trader } from './wallet/directActions';
import { WizardConnectWallet, type WalletStatus } from './wallet/wizardConnect';
import { ContractsPage } from './pages/ContractsPage';
import { DocsPage } from './pages/DocsPage';
import { LandingPage } from './pages/LandingPage';
import { MarketPage } from './pages/MarketPage';
import { OnchainOffersPage } from './pages/OnchainOffersPage';
import { OptionsPage } from './pages/OptionsPage';
import { OrderbookPage } from './pages/OrderbookPage';
import { OtherNetworkPage } from './pages/OtherNetworkPage';
import { TradePage } from './pages/TradePage';
import { WANTED, isMissing, kept } from './network';
import { SERVER, fileOfPage, followServer } from './server';
import { readLink, type PageTab } from './tabs';

const STORAGE_IDENTITY_KEY = kept('optn_hedge_identity_v1');
const STORAGE_CANCEL_TOKENS_KEY = kept('optn_hedge_cancel_tokens_v1');

/** Opens a page by changing the address, so that a link, a reload and the back button all lead to it. */
const openTab = (tab: PageTab) => {
  window.location.hash = tab === 'home' ? '' : tab;
};

/** The contracts with this one in its newest state. */
const withContract = (contracts: MatchedContract[] | null, contract: MatchedContract): MatchedContract[] => [
  contract,
  ...(contracts ?? []).filter(({ contractAddress }) => contractAddress !== contract.contractAddress),
];

export function App() {
  const [hash, setHash] = useState(window.location.hash);
  const { tab: linkedTab, wish } = useMemo(() => readLink(hash), [hash]);
  const [oracles, setOracles] = useState<OracleWithTick[]>([]);
  const [oracleStatus, setOracleStatus] = useState<OracleRelayStatusDto | null>(
    null,
  );
  const [offers, setOffers] = useState<EnrichedP2POffer[]>([]);
  const [contracts, setContracts] = useState<MatchedContract[] | null>(null);
  const [selectedContractAddr, setSelectedContractAddr] = useState<
    string | null
  >(null);
  const [serverAway, setServerAway] = useState(false);
  const [serverNetwork, setServerNetwork] = useState<Network | null>(null);
  const network = serverNetwork ?? WANTED ?? 'mainnet';
  const isClosed = isMissing(WANTED, serverNetwork, serverAway);
  const [hasOptions, setHasOptions] = useState(false);
  const [hasOnchainOffers, setHasOnchainOffers] = useState(false);
  // From before they were switched off. Their owners need the page to take them back.
  const [hasOpenOffers, setHasOpenOffers] = useState(false);
  const showsOffers = hasOnchainOffers || hasOpenOffers;
  // Only a server that has options, or offers on the chain, can show their page.
  const isElsewhere = (linkedTab === 'options' && !hasOptions) || (linkedTab === 'offers' && !showsOffers);
  const activeTab = isElsewhere ? 'home' : linkedTab;
  const [walletOpen, setWalletOpen] = useState(false);
  const [wallet, setWallet] = useState<WizardConnectWallet | null>(null);
  const [walletStatus, setWalletStatus] = useState<WalletStatus>({ state: 'disconnected' });

  const [identity, setIdentity] = useState<UserIdentity | null>(() => {
    try {
      const raw = localStorage.getItem(STORAGE_IDENTITY_KEY);
      if (!raw) return null;
      const parsed = JSON.parse(raw) as Partial<UserIdentity>;
      if (!parsed.address || !parsed.publicKey) return null;
      return {
        address: parsed.address,
        publicKey: parsed.publicKey,
        label: parsed.label ?? 'My wallet',
        source: parsed.source === 'wizardconnect' ? 'wizardconnect' : 'manual',
      };
    } catch {
      return null;
    }
  });

  const [cancelTokens, setCancelTokens] = useState<Record<string, string>>(
    () => {
      try {
        const raw = localStorage.getItem(STORAGE_CANCEL_TOKENS_KEY);
        return raw ? (JSON.parse(raw) as Record<string, string>) : {};
      } catch {
        return {};
      }
    },
  );

  const saveIdentity = (next: UserIdentity | null) => {
    setIdentity(next);
    if (next) {
      localStorage.setItem(STORAGE_IDENTITY_KEY, JSON.stringify(next));
    } else {
      localStorage.removeItem(STORAGE_IDENTITY_KEY);
    }
  };

  const refreshAll = useCallback(async () => {
    const [oraclesRes, offersRes, contractsRes] = await Promise.all([
      api.getOracles(true).catch(() => null),
      api.getOffers().catch(() => null),
      api.getContracts().catch(() => null),
    ]);
    if (oraclesRes) {
      setOracles(oraclesRes.oracles);
      if (oraclesRes.oracleStatus) {
        setOracleStatus(oraclesRes.oracleStatus);
      }
    }
    if (offersRes) setOffers(offersRes.offers);
    if (contractsRes) setContracts(contractsRes.contracts);
  }, []);

  useEffect(() => {
    const follow = () => setHash(window.location.hash);
    window.addEventListener('hashchange', follow);
    return () => window.removeEventListener('hashchange', follow);
  }, []);

  // A paired wallet becomes the identity for offers and contracts.
  useEffect(() => {
    if (walletStatus.state === 'connected' && wallet) {
      const main = wallet.identity();
      saveIdentity({
        address: main.address,
        publicKey: main.publicKeyHex,
        label: walletStatus.walletName ?? 'WizardConnect wallet',
        source: 'wizardconnect',
      });
    } else if (walletStatus.state === 'disconnected' && identity?.source === 'wizardconnect') {
      saveIdentity(null);
    }
    // Reacts to wallet changes only; identity and saveIdentity are deliberately left out.
  }, [walletStatus.state, walletStatus.walletName, wallet]);

  useEffect(() => {
    let unsubscribe: (() => void) | undefined;
    const receive = (text: string) => {
      try {
        const msg = JSON.parse(text) as {
          type: string;
          ticks?: OraclePriceTick[];
          oracleStatus?: OracleRelayStatusDto;
          offer?: EnrichedP2POffer;
          offerId?: string;
          contract?: MatchedContract;
        };
        if (
          (msg.type === 'hello' || msg.type === 'prices') &&
          Array.isArray(msg.ticks)
        ) {
          if (msg.oracleStatus) {
            setOracleStatus(msg.oracleStatus);
          }
          const tickMap = new Map(
            msg.ticks.map((t) => [t.publicKey.toLowerCase(), t]),
          );
          setOracles((prev) =>
            prev.map((o) => ({
              ...o,
              latestTick: tickMap.get(o.publicKey.toLowerCase()) ?? o.latestTick,
            })),
          );
        } else if (msg.type === 'offer_created' && msg.offer) {
          setOffers((prev) => [
            msg.offer!,
            ...prev.filter((x) => x.id !== msg.offer!.id),
          ]);
        } else if (msg.type === 'offer_cancelled' && msg.offerId) {
          setOffers((prev) => prev.filter((x) => x.id !== msg.offerId));
        } else if (msg.type === 'offer_matched' && msg.contract) {
          setOffers((prev) => prev.filter((x) => x.id !== msg.offerId));
          setContracts((prev) => withContract(prev, msg.contract!));
        } else if (
          (msg.type === 'contract_updated' || msg.type === 'contract_created') &&
          msg.contract
        ) {
          setContracts((prev) => withContract(prev, msg.contract!));
        }
      } catch {
        // Ignore malformed socket frames
      }
    };
    const stop = followServer(api.health, {
      here: (health) => {
        setServerAway(false);
        setServerNetwork(health.network);
        // Nothing from the other network gets onto the page.
        if (WANTED && WANTED !== health.network) return;
        setHasOptions(health.options === true);
        setHasOnchainOffers(health.onchainOffers === true);
        if (!health.onchainOffers) {
          const count = ({ offers }: { offers: unknown[] }) => setHasOpenOffers(offers.length > 0);
          void api.getOnchainOffers().then(count, () => undefined);
        }
        void refreshAll();
        // One WizardConnect wallet per page load, and none before the server has named its network.
        if (unsubscribe) return;
        const instance = new WizardConnectWallet(health.network === 'chipnet' ? 'bchtest' : 'bitcoincash');
        unsubscribe = instance.subscribe(setWalletStatus);
        setWallet(instance);
        void instance.resume();
      },
      away: () => setServerAway(true),
      message: receive,
    });
    return () => {
      stop();
      unsubscribe?.();
    };
  }, [refreshAll]);

  const handleOfferCreated = (
    offer: EnrichedP2POffer,
    cancelToken: string,
  ) => {
    setOffers((prev) => [offer, ...prev.filter((o) => o.id !== offer.id)]);
    const nextTokens = { ...cancelTokens, [offer.id]: cancelToken };
    setCancelTokens(nextTokens);
    localStorage.setItem(STORAGE_CANCEL_TOKENS_KEY, JSON.stringify(nextTokens));
  };

  const handleOfferCancelled = (offerId: string) => {
    setOffers((prev) => prev.filter((o) => o.id !== offerId));
  };

  let trader: Trader | null = null;
  if (walletStatus.state === 'connected' && wallet) trader = { wallet };
  else if (identity?.source === 'manual') trader = { identity };

  const openContract = (address: string) => {
    setSelectedContractAddr(address);
    openTab('contracts');
  };

  const handleContractUpdated = (contract: MatchedContract) => setContracts((prev) => withContract(prev, contract));

  const handleContractMatched = (contract: MatchedContract) => {
    handleContractUpdated(contract);
    openContract(contract.contractAddress);
  };

  return (
    <div>
      <Navbar
        network={WANTED ?? serverNetwork}
        isClosed={isClosed}
        activeTab={activeTab}
        hasOptions={hasOptions}
        hasOnchainOffers={showsOffers}
        onNavigate={openTab}
        oracles={oracles}
        oracleStatus={oracleStatus}
        identity={identity}
        onOpenWallet={() => setWalletOpen(true)}
      />

      <main className="container main">
        {isClosed && (
          <OtherNetworkPage
            wanted={WANTED ?? 'mainnet'}
            hasMainnet={Boolean(import.meta.env.VITE_MAINNET_SERVER_URL)}
            place={window.location}
          />
        )}
        {serverAway && !isClosed && (
          <div className="alert alert-error" role="status">
            The server of this site does not answer right now. Contracts on the chain stay as they are. This page keeps
            trying.
            {SERVER && (
              <>
                {' '}
                If your computer is in the same private network as the server, your browser may keep this page away from
                it. Then <a href={`${SERVER}/${hash}`}>open the site at the server itself</a>.
              </>
            )}
          </div>
        )}
        {!isClosed && (serverNetwork ?? WANTED) === 'mainnet' && (
          <div className="alert alert-warning" role="note">
            Real coins. This site is new, and nobody from outside has audited it. Trade only what you can afford to lose.
          </div>
        )}
        {activeTab !== 'contracts' && <WaitingContract contracts={contracts ?? []} onOpenContract={openContract} />}
        {!isClosed && <ErrorBoundary key={activeTab}>
          {activeTab === 'home' && (
            <LandingPage
              oracles={oracles}
              contracts={contracts}
              hasOptions={hasOptions}
              hasOnchainOffers={hasOnchainOffers}
              network={network}
              testAddress={walletStatus.state === 'connected' && wallet ? wallet.identity().address : null}
              onNavigate={openTab}
              onOpenWallet={() => setWalletOpen(true)}
            />
          )}
          {activeTab === 'market' && <MarketPage hasOptions={hasOptions} />}
          {activeTab === 'trade' && (
            <TradePage
              oracles={oracles}
              offers={offers}
              trader={trader}
              onOpenWallet={() => setWalletOpen(true)}
              onOfferCreated={handleOfferCreated}
              onContractMatched={handleContractMatched}
            />
          )}
          {activeTab === 'auction' && (
            <AuctionPage
              key={hash}
              wish={wish}
              oracles={oracles}
              wallet={wallet}
              walletStatus={walletStatus}
              onOpenWallet={() => setWalletOpen(true)}
              onOpenContract={openContract}
            />
          )}
          {activeTab === 'offers' && (
            <OnchainOffersPage
              key={hash}
              isOn={hasOnchainOffers}
              wish={wish}
              oracles={oracles}
              network={network}
              wallet={wallet}
              walletStatus={walletStatus}
              onOpenWallet={() => setWalletOpen(true)}
            />
          )}
          {activeTab === 'options' && (
            <OptionsPage
              key={hash}
              wish={wish}
              oracles={oracles}
              network={network}
              wallet={wallet}
              walletStatus={walletStatus}
              onOpenWallet={() => setWalletOpen(true)}
            />
          )}
          {activeTab === 'orderbook' && (
            <OrderbookPage
              hasOnchainOffers={hasOnchainOffers}
              oracles={oracles}
              offers={offers}
              cancelTokens={cancelTokens}
              trader={trader}
              onOpenWallet={() => setWalletOpen(true)}
              onRefresh={() => void refreshAll()}
              onOfferCancelled={handleOfferCancelled}
              onContractMatched={handleContractMatched}
            />
          )}
          {activeTab === 'contracts' && (
            <ContractsPage
              network={network}
              contracts={contracts}
              selectedAddress={selectedContractAddr}
              onSelectAddress={setSelectedContractAddr}
              onContractUpdated={handleContractUpdated}
              identity={identity}
              wallet={wallet}
              walletStatus={walletStatus}
              onOpenWallet={() => setWalletOpen(true)}
            />
          )}
          {activeTab === 'docs' && (
            <DocsPage
              oracles={oracles}
              oracleStatus={oracleStatus}
              network={network}
              hasOptions={hasOptions}
              hasOnchainOffers={hasOnchainOffers}
            />
          )}
        </ErrorBoundary>}
      </main>

      <footer className="footer">
        <div
          className="container"
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 12,
          }}
        >
          <span>
            OPTN Hedge by <strong>OPTN Labs</strong> · MIT License · Non-Custodial
            P2P AnyHedge v0.12
          </span>
          <div style={{ display: 'flex', gap: 16 }}>
            <a
              href={fileOfPage('docs/archive/AnyHedge_Whitepaper.pdf')}
              target="_blank"
              rel="noreferrer"
            >
              Whitepaper
            </a>
            <a
              href={fileOfPage('docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf')}
              target="_blank"
              rel="noreferrer"
            >
              Numerical Audit
            </a>
          </div>
        </div>
      </footer>

      {walletOpen && (
        <WalletModal
          network={network}
          identity={identity}
          wallet={wallet}
          walletStatus={walletStatus}
          onSave={saveIdentity}
          onClose={() => setWalletOpen(false)}
        />
      )}
    </div>
  );
}
