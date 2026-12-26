import { createElement, type ComponentProps } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { OracleWithTick } from '../api';
import { App } from '../App';
import { Navbar } from '../components/Navbar';
import { PAGE_TABS } from '../tabs';
import type { EnrichedP2POffer, MatchedContract } from '../types';
import { WizardConnectWallet, type WalletStatus } from '../wallet/wizardConnect';
import { AuctionPage } from './AuctionPage';
import { ContractsPage } from './ContractsPage';
import { DocsPage } from './DocsPage';
import { LandingPage } from './LandingPage';
import { OnchainOffersPage } from './OnchainOffersPage';
import { OrderbookPage } from './OrderbookPage';
import { OtherNetworkPage } from './OtherNetworkPage';
import { TradePage } from './TradePage';

/** Draws the pages for somebody who has not paired a wallet. A page that throws here is blank for every visitor. */

const nothing = () => undefined;
const away: WalletStatus = { state: 'disconnected' };
const wallets = [null, new WizardConnectWallet('bchtest')];

const usd = {
  publicKey: '02'.padEnd(66, 'a'),
  unitCode: 'USD',
  unitName: 'US Dollars',
  pairLabel: 'USD/BCH',
  attestationScaling: 100,
  minimumNominalUnits: 500,
  maximumNominalUnits: 1_000_000,
  minimumDurationInSeconds: 7_200,
  maximumDurationInSeconds: 7_776_000,
  minimumLowLiquidationPriceMultiplier: 0.5,
  maximumLowLiquidationPriceMultiplier: 0.95,
  minimumHighLiquidationPriceMultiplier: 1.05,
  maximumHighLiquidationPriceMultiplier: 10,
  hedgeFixedHighLiquidationPriceMultiplier: 5,
  openForNewContracts: true,
  latestTick: null,
} as unknown as OracleWithTick;

const offer = {
  id: 'optn_1',
  unitCode: 'USD',
  mode: 'hedge',
  makerSide: 'short',
  takerSide: 'long',
  makerPremiumBps: 0,
  estimatedTakerInputSatoshis: null,
  estimatedTotalDevFeeSatoshis: null,
} as EnrichedP2POffer;

const contractIn = (status: MatchedContract['status']): MatchedContract =>
  ({
    contractAddress: 'bchtest:pvcontract',
    unitCode: 'USD',
    mode: 'hedge',
    shortMutualRedeemPublicKey: '02aa',
    longMutualRedeemPublicKey: '02bb',
    humanStartPrice: 188.8,
    startPrice: '18880',
    nominalUnits: 1_000,
    payoutSats: '10593220',
    shortRequiredFundingSatoshis: '5310000',
    longRequiredFundingSatoshis: '5310000',
    maturityTimestamp: '1798200000',
    devFeeOutputs: [],
    totalDevFeeSatoshis: '0',
    createdAt: 1,
    status,
  }) as unknown as MatchedContract;

it('a network without a server shows nothing but the way to the other one', () => {
  const place = { pathname: '/optn-hedge/', hash: '#auction' };
  const page = (wanted: 'chipnet' | 'mainnet', hasMainnet = false) =>
    renderToStaticMarkup(createElement(OtherNetworkPage, { wanted, hasMainnet, place }));
  expect(page('mainnet')).toContain('Mainnet is not open yet');
  expect(page('mainnet')).toContain('There are no orders, offers or contracts with real coins');
  // Where there is a server for it, there can be contracts, also while this visitor does not reach it.
  expect(page('mainnet', true)).toContain('Mainnet does not answer');
  expect(page('mainnet', true)).not.toContain('There are no');
  expect(page('mainnet')).toContain('href="/optn-hedge/?network=chipnet#auction"');
  expect(page('chipnet')).toContain('href="/optn-hedge/?network=mainnet#auction"');
});

describe('what a server has', () => {
  const usual = { oracles: [usd], onOpenWallet: nothing, onNavigate: nothing };
  const pagesFor = (network: 'chipnet' | 'mainnet', hasOptions: boolean, hasOnchainOffers: boolean) => {
    const has = { network, hasOptions, hasOnchainOffers };
    const pages = [
      createElement(Navbar, { ...usual, ...has, isClosed: false, activeTab: 'home', oracleStatus: null, identity: null }),
      createElement(LandingPage, { ...usual, ...has, contracts: [], testAddress: null }),
      createElement(DocsPage, { ...usual, ...has, oracleStatus: null }),
      createElement(OrderbookPage, {
        ...usual,
        hasOnchainOffers,
        offers: [],
        cancelTokens: {},
        trader: null,
        onRefresh: nothing,
        onOfferCancelled: nothing,
        onContractMatched: nothing,
      }),
    ];
    return pages.map((page) => renderToStaticMarkup(page));
  };

  it('is what its pages lead to', () => {
    for (const network of ['chipnet', 'mainnet'] as const) {
      for (const [hasOptions, hasOnchainOffers] of [[true, true], [true, false], [false, true], [false, false]]) {
        const [menu, home, docs, orderbook] = pagesFor(network, hasOptions, hasOnchainOffers);
        expect(menu.includes('On-chain offers')).toBe(hasOnchainOffers);
        expect(menu.includes('Options (no oracle)')).toBe(hasOptions);
        const leads = (tab: string) => [home, docs, orderbook].map((page) => page.includes(`href="#${tab}"`));
        const isChipnet = network === 'chipnet';
        expect(leads('offers')).toEqual([isChipnet && hasOnchainOffers, false, hasOnchainOffers]);
        expect(leads('options')).toEqual([isChipnet && hasOptions, hasOptions, false]);
        expect(docs.includes(hasOnchainOffers ? 'Three ways' : 'Two ways')).toBe(true);
        expect(docs.includes('A new site')).toBe(!hasOptions && !hasOnchainOffers);
        expect(orderbook).toContain(hasOnchainOffers ? 'on the chain</a>.' : 'auction</a>.');
      }
    }
  });

  it('is not said to be on chipnet when it is on mainnet', () => {
    const [, home, docs] = pagesFor('mainnet', false, false);
    for (const page of [home, docs]) {
      expect(page).not.toContain('Works on chipnet');
      expect(page).toContain('With real coins');
      expect(page).toContain('On chipnet only, until an audit');
    }
    expect(home).not.toContain('Try it with test coins');
    for (const page of pagesFor('chipnet', true, true)) expect(page).not.toContain('With real coins');
  });
});

describe('the warning about real coins', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it.each([['?network=mainnet', true], ['?network=chipnet', false], ['', false]])(
    'on a page with the address %j: %s',
    async (search, expected) => {
      vi.stubGlobal('window', { location: { hash: '#trade', search, origin: 'https://hedge.example' } });
      vi.resetModules();
      const { App: Fresh } = await import('../App');
      expect(renderToStaticMarkup(createElement(Fresh)).includes('Trade only what you can afford to lose')).toBe(expected);
    },
  );
});

describe('without a wallet', () => {
  afterEach(() => vi.unstubAllGlobals());

  it.each(PAGE_TABS)('#%s is drawn before the server has answered', (tab) => {
    vi.stubGlobal('window', { location: { hash: `#${tab}`, origin: 'https://hedge.example' } });
    const page = renderToStaticMarkup(createElement(App));
    expect(page).toContain('OPTN Hedge');
    expect(page).not.toContain('This page stopped working');
  });

  it.each(['awaiting_funding', 'funded', 'settlement_ready', 'settled', 'voided'] as const)(
    'a contract that is %s is drawn',
    (status) => {
      for (const wallet of wallets) {
        const page = renderToStaticMarkup(
          createElement(ContractsPage, {
            network: 'chipnet',
            contracts: [contractIn(status)],
            selectedAddress: null,
            onSelectAddress: nothing,
            onContractUpdated: nothing,
            identity: null,
            wallet,
            walletStatus: away,
            onOpenWallet: nothing,
          }),
        );
        expect(page).toContain('All contracts (1)');
      }
    },
  );

  it.each([[undefined, false], ['ab'.repeat(32), true]])('a payout that only nodes have so far (%s) is shown', (txid, isOut) => {
    const page = renderToStaticMarkup(
      createElement(ContractsPage, {
        network: 'chipnet',
        contracts: [{ ...contractIn('settlement_ready'), settlementTxId: txid }],
        selectedAddress: null,
        onSelectAddress: nothing,
        onContractUpdated: nothing,
        identity: null,
        wallet: null,
        walletStatus: away,
        onOpenWallet: nothing,
      }),
    );
    expect(page.includes('nodes of the network got it directly')).toBe(isOut);
    expect(page.includes('ab'.repeat(32))).toBe(isOut);
    expect(page).toContain('Broadcast Settlement');
  });

  it.each([[20, 0], [21, 1], [124, 104]])('of %i contracts it shows the newest 20 and offers the other %i', (all, left) => {
    const contracts = Array.from({ length: all }, (_, index) => ({
      ...contractIn('settled'),
      contractAddress: `bchtest:number-${index + 1}.`,
      createdAt: index + 1,
    }));
    const page = renderToStaticMarkup(
      createElement(ContractsPage, {
        network: 'chipnet',
        contracts,
        selectedAddress: null,
        onSelectAddress: nothing,
        onContractUpdated: nothing,
        identity: null,
        wallet: null,
        walletStatus: away,
        onOpenWallet: nothing,
      }),
    );
    expect(page).toContain(`All contracts (${all})`);
    expect(page.match(/aria-pressed/g)).toHaveLength(20);
    expect(page).toContain(`number-${all}.`);
    expect(page).toContain(`number-${all - 19}.`);
    expect(page.includes(`number-${all - 20}.`)).toBe(false);
    if (left > 0) expect(page).toContain(`Show the other ${left}`);
    else expect(page).not.toContain('Show the other');
  });

  it('on-chain offers that are switched off can only be taken back', () => {
    const network = 'mainnet' as const;
    const usual = { oracles: [usd], network, wish: new URLSearchParams(), onOpenWallet: nothing };
    for (const isOn of [true, false]) {
      const page = renderToStaticMarkup(
        createElement(OnchainOffersPage, { ...usual, isOn, wallet: null, walletStatus: away }),
      );
      expect(page).toContain('My offers');
      expect(page.includes('Connect a wallet to post or take')).toBe(isOn);
      expect(page.includes('Nobody can post or take')).toBe(!isOn);
    }
  });

  it('the forms and lists are drawn with and without a price', () => {
    const tick = { priceValue: 18_880, humanPrice: 188.8, attestationScaling: 100 } as OracleWithTick['latestTick'];
    for (const wallet of wallets) {
      for (const oracles of [[usd], [{ ...usd, latestTick: tick }]]) {
        const usual = { oracles, onOpenWallet: nothing };
        const signing = { ...usual, wish: new URLSearchParams(), wallet, walletStatus: away };
        const pages = [
          createElement(LandingPage, {
            ...usual,
            contracts: [contractIn('settled')],
            hasOptions: true,
            hasOnchainOffers: true,
            network: 'chipnet',
            testAddress: wallet && 'bchtest:qq',
            onNavigate: nothing,
          }),
          createElement(AuctionPage, { ...signing, onOpenContract: nothing }),
          createElement(OnchainOffersPage, { ...signing, isOn: true, network: 'chipnet' }),
          createElement(TradePage, {
            ...usual,
            offers: [offer],
            trader: wallet && { wallet },
            onOfferCreated: nothing,
            onContractMatched: nothing,
          } satisfies ComponentProps<typeof TradePage>),
          createElement(OrderbookPage, {
            ...usual,
            hasOnchainOffers: true,
            offers: [offer],
            cancelTokens: {},
            trader: wallet && { wallet },
            onRefresh: nothing,
            onOfferCancelled: nothing,
            onContractMatched: nothing,
          }),
          createElement(DocsPage, {
            oracles,
            oracleStatus: null,
            network: 'chipnet',
            hasOptions: true,
            hasOnchainOffers: true,
          }),
        ];
        for (const page of pages) expect(renderToStaticMarkup(page)).not.toBe('');
      }
    }
  });
});
