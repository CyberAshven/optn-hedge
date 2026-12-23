import { useCallback, useEffect, useMemo, useState } from 'react';
import type {
  EnrichedP2POffer,
  MatchedContract,
  OraclePriceTick,
  OracleRelayStatusDto,
} from './types';
import { api, type OracleWithTick } from './api';
import { Navbar, type UserIdentity } from './components/Navbar';
import { WalletModal } from './components/WalletModal';
import type { Network } from './core/core';
import { AuctionPage } from './pages/AuctionPage';
import { WizardConnectWallet, type WalletStatus } from './wallet/wizardConnect';
import { ContractsPage } from './pages/ContractsPage';
import { DocsPage } from './pages/DocsPage';
import { LandingPage } from './pages/LandingPage';
import { MarketPage } from './pages/MarketPage';
import { OnchainOffersPage } from './pages/OnchainOffersPage';
import { OptionsPage } from './pages/OptionsPage';
import { OrderbookPage } from './pages/OrderbookPage';
import { TradePage } from './pages/TradePage';
import { readLink, type PageTab } from './tabs';

const STORAGE_IDENTITY_KEY = 'optn_hedge_identity_v1';
const STORAGE_CANCEL_TOKENS_KEY = 'optn_hedge_cancel_tokens_v1';

/** Opens a page by changing the address, so that a link, a reload and the back button all lead to it. */
const openTab = (tab: PageTab) => {
  window.location.hash = tab === 'home' ? '' : tab;
};

export function App() {
  const [hash, setHash] = useState(window.location.hash);
  const { tab: linkedTab, wish } = useMemo(() => readLink(hash), [hash]);
  const [oracles, setOracles] = useState<OracleWithTick[]>([]);
  const [oracleStatus, setOracleStatus] = useState<OracleRelayStatusDto | null>(
    null,
  );
  const [offers, setOffers] = useState<EnrichedP2POffer[]>([]);
  const [contracts, setContracts] = useState<MatchedContract[]>([]);
  const [selectedContractAddr, setSelectedContractAddr] = useState<
    string | null
  >(null);
  const [network, setNetwork] = useState<Network>('mainnet');
  const [hasOptions, setHasOptions] = useState(false);
  // Only a server that has options can show their page.
  const activeTab = linkedTab === 'options' && !hasOptions ? 'home' : linkedTab;
  const [walletOpen, setWalletOpen] = useState(false);
  const [wallet, setWallet] = useState<WizardConnectWallet | null>(null);
  const [walletStatus, setWalletStatus] = useState<WalletStatus>({ state: 'disconnected' });

  const [identity, setIdentity] = useState<UserIdentity | null>(() => {
    try {
      const raw = localStorage.getItem(STORAGE_IDENTITY_KEY);
      if (!raw) return null;
      const parsed = JSON.parse(raw) as Partial<UserIdentity> & { isLocalTestKey?: boolean };
      if (!parsed.address || !parsed.publicKey) return null;
      return {
        address: parsed.address,
        publicKey: parsed.publicKey,
        label: parsed.label ?? 'My wallet',
        source: parsed.source ?? (parsed.isLocalTestKey ? 'test' : 'manual'),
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
    void refreshAll();
  }, [refreshAll]);

  useEffect(() => {
    const follow = () => setHash(window.location.hash);
    window.addEventListener('hashchange', follow);
    return () => window.removeEventListener('hashchange', follow);
  }, []);

  // One WizardConnect wallet per page load, on the server's network.
  useEffect(() => {
    let unsubscribe: (() => void) | undefined;
    let cancelled = false;
    api
      .health()
      .catch((): Awaited<ReturnType<typeof api.health>> => ({ network: 'mainnet' }))
      .then((health) => {
        if (cancelled) return;
        setNetwork(health.network);
        setHasOptions(health.options === true);
        const instance = new WizardConnectWallet(health.network === 'chipnet' ? 'bchtest' : 'bitcoincash');
        unsubscribe = instance.subscribe(setWalletStatus);
        setWallet(instance);
        void instance.resume();
      });
    return () => {
      cancelled = true;
      unsubscribe?.();
    };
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
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${proto}//${window.location.host}/ws`);

    ws.onmessage = (evt) => {
      try {
        const msg = JSON.parse(evt.data as string) as {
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
          setContracts((prev) => [
            msg.contract!,
            ...prev.filter(
              (c) => c.contractAddress !== msg.contract!.contractAddress,
            ),
          ]);
        } else if (
          (msg.type === 'contract_updated' || msg.type === 'contract_created') &&
          msg.contract
        ) {
          setContracts((prev) => [
            msg.contract!,
            ...prev.filter((c) => c.contractAddress !== msg.contract!.contractAddress),
          ]);
        }
      } catch {
        // Ignore malformed socket frames
      }
    };

    return () => ws.close();
  }, []);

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

  const openContract = (address: string) => {
    setSelectedContractAddr(address);
    openTab('contracts');
  };

  const handleContractMatched = (contract: MatchedContract) => {
    setContracts((prev) => [
      contract,
      ...prev.filter((c) => c.contractAddress !== contract.contractAddress),
    ]);
    openContract(contract.contractAddress);
  };

  const handleContractUpdated = (contract: MatchedContract) => {
    setContracts((prev) =>
      prev.map((c) =>
        c.contractAddress === contract.contractAddress ? contract : c,
      ),
    );
  };

  return (
    <div>
      <Navbar
        activeTab={activeTab}
        hasOptions={hasOptions}
        onNavigate={openTab}
        oracles={oracles}
        oracleStatus={oracleStatus}
        identity={identity}
        onOpenWallet={() => setWalletOpen(true)}
      />

      <main className="container main">
        {activeTab === 'home' && (
          <LandingPage
            oracles={oracles}
            openOffersCount={offers.length}
            contractsCount={contracts.length}
            hasOptions={hasOptions}
            onNavigate={openTab}
          />
        )}
        {activeTab === 'market' && <MarketPage hasOptions={hasOptions} />}
        {activeTab === 'trade' && (
          <TradePage
            oracles={oracles}
            offers={offers}
            identity={identity}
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
            wish={wish}
            oracles={oracles}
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
            oracles={oracles}
            offers={offers}
            cancelTokens={cancelTokens}
            identity={identity}
            onOpenWallet={() => setWalletOpen(true)}
            onRefresh={() => void refreshAll()}
            onOfferCancelled={handleOfferCancelled}
            onContractMatched={handleContractMatched}
          />
        )}
        {activeTab === 'contracts' && (
          <ContractsPage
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
          <DocsPage oracles={oracles} oracleStatus={oracleStatus} />
        )}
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
              href="/docs/archive/AnyHedge_Whitepaper.pdf"
              target="_blank"
              rel="noreferrer"
            >
              Whitepaper
            </a>
            <a
              href="/docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf"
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
