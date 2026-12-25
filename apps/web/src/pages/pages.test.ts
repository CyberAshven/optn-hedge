import { createElement, type ComponentProps } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { OracleWithTick } from '../api';
import { App } from '../App';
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
  const page = (wanted: 'chipnet' | 'mainnet') =>
    renderToStaticMarkup(createElement(OtherNetworkPage, { wanted, place }));
  expect(page('mainnet')).toContain('Mainnet is not open yet');
  expect(page('mainnet')).toContain('href="/optn-hedge/?network=chipnet#auction"');
  expect(page('chipnet')).toContain('href="/optn-hedge/?network=mainnet#auction"');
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
            network: 'chipnet',
            testAddress: wallet && 'bchtest:qq',
            onNavigate: nothing,
          }),
          createElement(AuctionPage, { ...signing, onOpenContract: nothing }),
          createElement(OnchainOffersPage, { ...signing, network: 'chipnet' }),
          createElement(TradePage, {
            ...usual,
            offers: [offer],
            trader: wallet && { wallet },
            onOfferCreated: nothing,
            onContractMatched: nothing,
          } satisfies ComponentProps<typeof TradePage>),
          createElement(OrderbookPage, {
            ...usual,
            offers: [offer],
            cancelTokens: {},
            trader: wallet && { wallet },
            onRefresh: nothing,
            onOfferCancelled: nothing,
            onContractMatched: nothing,
          }),
          createElement(DocsPage, { oracles, oracleStatus: null }),
        ];
        for (const page of pages) expect(renderToStaticMarkup(page)).not.toBe('');
      }
    }
  });
});
