// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

import type {
  ContractSide,
  MatchedContract,
  MutualCloseKind,
  NewOrder,
  OfferTerms,
  OnchainOffer,
  OraclePriceTick,
  P2POffer,
  SettlementEvaluation,
} from './types';

/**
 * The Rust core (`crates/optn-wasm`) in the browser. It builds what the wallet signs from the terms this page shows.
 * Where a server has to build it, because only the server knows a part, the core checks it first. So no server can
 * make a wallet sign something else. `npm run build:core` makes `optn.wasm`.
 */

export type Network = 'mainnet' | 'chipnet';

export interface TokenAmount {
  category: string;
  /** In the token's smallest unit. */
  amount: string;
}

export interface Assets {
  satoshis: string;
  token?: TokenAmount;
}

/** An unspent output and what it holds. */
export interface Holding extends Assets {
  txid: string;
  vout: number;
}

/** A coin on the P2PKH address of one of the wallet's keys. */
export interface OwnedCoin extends Holding {
  publicKey: string;
}

export interface OptionTerms {
  writerPubkey: string;
  premiumSatoshis: string;
  /** Unix seconds. */
  offerEnd: number;
  expiry: number;
  /** What the holder pays the writer for the collateral. */
  strike: Assets;
  /** The contract makes every buyer pay it. */
  fee?: OptionFee;
  /** A way out before the end, for the right to buy BCH. */
  early?: EarlyEnd;
}

/** How an option can end before its end: in an auction that the writer or the watch key starts. */
export interface EarlyEnd {
  /** What the writer gets in an auction that the watch key starts. They themselves can start one for less. */
  tokens: string;
  /** Can start an auction for the writer, and nothing else. */
  watchPubkey?: string;
  /** What the writer gets in the auction that is on. */
  running?: string;
}

/** What the share of a holder falls with: the time of the network after the end, or the age of a coin in an early
 * auction, in steps of 512 seconds. */
export type Clock = { time: number } | { age: number };

/** What goes to the site on which an option was offered, to the P2SH32 address of a script with this hash. */
export interface OptionFee {
  satoshis: string;
  scriptHash: string;
}

/** The coin of an offer or an option, and what its script says. */
export interface OptionCoin {
  terms: OptionTerms;
  coin: Holding;
}

/** What the maker of a spot order commits to. How much they trade is what its coin holds. */
export interface SpotTerms {
  makerPubkey: string;
  /** What the maker does with BCH. */
  side: 'sell' | 'buy';
  /** The dollar token. */
  category: string;
  /** The smallest units of the token for one BCH. */
  price: string;
  /** The least that one fill swaps, unless it takes all that is left. */
  minSatoshis: string;
  /** Unix seconds. From then on anyone may send the order home. */
  end: number;
  /** Paid by whoever fills the order: so many millionths of the satoshis, to the script with this hash. */
  fee?: { rate: number; scriptHash: string };
}

/** The coin of a spot order, and what its script says. */
export interface SpotOrder {
  terms: SpotTerms;
  coin: Holding;
  /** The commitment of an NFT that somebody has put into the coin. Such an order is not on offer any more. */
  nft?: string;
}

/** A part of an order, or all of it, in satoshis. */
export interface SpotFill {
  order: SpotOrder;
  satoshis: string;
}

/** What a trade with the book comes to. The fee is not in the satoshis. */
export interface SpotPlan {
  fills: SpotFill[];
  /** Less than what was asked for when there is not enough on offer. */
  satoshis: string;
  tokens: string;
  fee: string;
}

export interface DollarToken {
  category: string;
  symbol: string;
  name: string;
  decimals: number;
}

/** A transaction for the wallet. */
export interface Draft {
  /** `bch_signTransaction` request in extended JSON. */
  request: string;
  /** The inputs the wallet signs, each with the public key it is locked to. */
  signers: Array<[number, string]>;
  minerFee: string;
}

/** What a trader asks for in a new offer on the chain. */
export interface OfferForm {
  seriesId: string;
  side: ContractSide;
  lots: number;
  minFillLots: number;
  limitPremiumBps: number;
  priceRangeBps: number;
  validForSeconds: number;
}

/** What somebody does with BCH who takes an offer. */
export type Deal = 'sell' | 'buy';

/** A price as the server shows it. The core checks that the oracle signed it, and when. */
type Tick = Pick<OraclePriceTick, 'rawMessageHex' | 'signatureHex' | 'priceValue'>;

/** What the maker of an offer with free terms and its taker agree to. An offer has these fields. */
export type DirectTerms = Pick<
  P2POffer,
  | 'unitCode'
  | 'makerSide'
  | 'mode'
  | 'collateralBch'
  | 'lowLiquidationPriceMultiplier'
  | 'highLiquidationPriceMultiplier'
  | 'durationInSeconds'
  | 'makerPremiumBps'
>;

/** What a trader agreed to before a contract was made: an order of the auction, or an offer with free terms. */
export type Agreement =
  | { order: { seriesId: string; lots: number; limitPremiumBps: number } }
  | { offer: DirectTerms };

/** A contract that waits for coins of this wallet. */
interface Matched {
  contract: MatchedContract;
  side: ContractSide;
  agreed: Agreement;
  /** Those for the contract that are still there, one of the trader's key first. */
  coins: OwnedCoin[];
  changeAddress: string;
  tick: Tick;
  now: number;
}

export interface AddressInfo {
  address: string;
  network: Network;
  isContract: boolean;
  scriptHash: string;
  copyTag: string;
  copyKeyHex: string;
}

export interface RecoveredContract {
  contract: MatchedContract;
  network: Network;
  startSequence: number;
  outputSatoshis: string;
  scriptHash: string;
  attestationScaling: number;
  knownOracle: boolean;
}

export interface FundingCoinCheck {
  txid: string;
  vout: number;
  satoshis: string;
}

export interface InspectedTx {
  txid: string;
  spendsOutpoint: boolean;
  contractOutputs: Array<{ address: string; vout: number; satoshis: string }>;
}

export interface SignedPriceInput {
  messageHex: string;
  signatureHex: string;
}

export interface SettlementScanResult {
  evaluation: SettlementEvaluation;
  reachedSequence: number;
  signedCount: number;
  validCount: number;
}

export interface BuiltSettlement {
  txHex: string;
  txid: string;
  fundingTxId: string;
  fundingVout: number;
  fundingSatoshis: string;
  shortPayoutSatoshis: string;
  longPayoutSatoshis: string;
  minerFeeSatoshis: string;
  shortPayoutAddress: string;
  longPayoutAddress: string;
  reason: 'pending' | 'liquidation' | 'maturation';
}

/** What the two sides of a hedge that the market settles have in it. */
export interface MarketHedge {
  /** What the hedger keeps, in the smallest unit of the dollar token. */
  dollars: string;
  /** All BCH of the contract. The hedger locks them until somebody takes the other side. */
  collateral: string;
  /** What the long side pays in. It goes to the hedger at once. */
  longPays: string;
  /** What is the hedger's in it once that is paid. */
  hedgerPays: string;
  /** The price of one BCH down to which the hedger has the full value. */
  lowestPrice: number;
  /** Only with a way out before the end: an auction begins when one BCH costs no more than `price`, and pays `dollars`. */
  early?: { price: number; dollars: string };
}

/** How a hedge that somebody bought can end early. */
export interface EarlyState {
  /** Whether an auction is on. */
  isOn: boolean;
  /** What the hedger gets in it, or should ask for in one that they start now. */
  dollars: string;
  /** The time of the network when the auction closes, or from which one can start. `null` while that is not known. */
  until: number | null;
  /** Until then the long side gets everything in the auction that is on, whoever brings the dollars. */
  wholeUntil: number | null;
  /** From then on none should start, because it would not be over before the end of the hedge. */
  lastStart: number;
}

export interface HedgePreview extends MarketHedge {
  /** What the hedger pays the long side at the start, as a part of the BCH that they protect. Below zero they get it. */
  premiumBps: number;
  /** What each side gets when BCH ends at a price, in satoshis. */
  payouts: Array<{ price: number; hedger: number; long: number }>;
}

/** A coin that swaps BCH and a token with anybody, as long as the product of the two does not shrink. */
export interface Pool {
  /** The hash of its owner's public key. */
  ownerHash: string;
  coin: Holding;
}

/** Everything that one transaction can swap with. */
export interface Liquidity {
  orders?: SpotOrder[];
  pools?: Pool[];
}

interface Methods {
  dollarTokens: [{ network: Network }, DollarToken[]];
  /** Where the test dollars wait, and how many one claim gives. */
  faucet: [{ network: Network }, { address: string; perClaim: string }];
  claimTestDollars: [{ coin: Holding; wallet: OwnedCoin[]; prompt: string }, Draft];
  offerOption: [
    { terms: OptionTerms; collateral: Assets; lots: number; wallet: OwnedCoin[]; prompt: string },
    Draft,
  ];
  /** The most that a new option names as the OPTN fee for its buyer. */
  optionFee: [{ terms: OptionTerms; collateral: Assets; now: number }, string];
  takeOptions: [{ offers: OptionCoin[]; wallet: OwnedCoin[]; prompt: string }, Draft];
  exerciseOptions: [{ options: OptionCoin[]; holder: string; wallet: OwnedCoin[]; prompt: string }, Draft];
  cancelOptions: [{ terms: OptionTerms; coins: Holding[]; prompt: string }, Draft];
  /** The least the holder gets from a settlement at `time`. */
  holderShare: [{ terms: OptionTerms; collateral: Assets } & Clock, Assets];
  /** Swaps the strike for the collateral after the end, or in an early auction: `payout` of it for the holder, the rest
   * for `keeper`. */
  settleOption: [
    {
      terms: OptionTerms;
      holder: string;
      coin: Holding;
      payout: string;
      wallet: OwnedCoin[];
      keeper: string;
      prompt: string;
    } & Clock,
    Draft,
  ];
  /** Starts an early auction that pays the writer `tokens`. The writer signs, or the watch key at the early strike, and
   * their `wallet` pays the miners. */
  startAuction: [
    { option: OptionCoin; holder: string; tokens: string; signer: string; wallet: OwnedCoin[]; prompt: string },
    Draft,
  ];
  /** Brings an option back to rest whose early auction nobody took part in. */
  resumeOption: [{ option: OptionCoin; holder: string }, Draft];
  /** Puts a spot order on offer. It replaces `old` ones of the same maker. */
  offerSpot: [{ terms: SpotTerms; satoshis: string; old?: SpotOrder[]; wallet: OwnedCoin[]; prompt: string }, Draft];
  /** What changes hands in a fill. The fee comes on top. Tokens come in whole units, so it can be a little more. */
  spotSwap: [SpotFill, { satoshis: string; tokens: string; fee: string }];
  /** The fills for somebody who buys or sells right away, `most` of them, those with the best prices first. */
  tradeNow: [{ orders: SpotOrder[]; deal: Deal; satoshis: string; most: number }, SpotPlan];
  fillSpot: [{ fills: SpotFill[]; taker: string; wallet: OwnedCoin[]; prompt: string }, Draft];
  cancelSpot: [{ orders: SpotOrder[]; prompt: string }, Draft];
  /** Sends an order home that is filled or over. Nobody signs. */
  spotHome: [{ order: SpotOrder }, Draft];
  /** Uses an option with what it holds: orders and pools swap a part of it for the strike. `gain` is what the holder gets. */
  exerciseThrough: [
    { option: OptionCoin; holder: string; liquidity: Liquidity; wallet: OwnedCoin[]; prompt: string },
    Draft & { gain: { satoshis: string; tokens: string } },
  ];
  /** The same after the end, by anybody. They keep `marginBps` of what the strike costs. */
  settleThrough: [
    {
      option: OptionCoin;
      holder: string;
      liquidity: Liquidity;
      marginBps: number;
      wallet: OwnedCoin[];
      keeper: string;
      prompt: string;
    } & Clock,
    Draft,
  ];
  /** Fills orders that pay each other, when that leaves `least` satoshis or more. It takes no coin for that. */
  crossSpot: [{ liquidity: Liquidity; least: string; own: string; prompt: string }, Draft];
  reclaimOption: [{ terms: OptionTerms; holder?: string; coin: Holding }, Draft];
  /** BCH coins that hold `satoshis` together, the largest first. With a `publicKey` one of that key comes first. */
  chooseCoins: [{ wallet: OwnedCoin[]; satoshis: string; publicKey?: string }, OwnedCoin[]];
  /** The most that a side can end up paying for a contract with free terms. */
  directFunds: [{ terms: DirectTerms; side: ContractSide; price: number }, string];
  offerLimits: [
    { seriesId: string },
    { highLiquidationBps: number; maxWindowSeconds: Record<ContractSide, number> },
  ];
  /** The satoshis a new offer locks. */
  offerFunds: [{ form: OfferForm; price: number; now: number }, string];
  postOffer: [{ form: OfferForm; tick: Tick; wallet: OwnedCoin[]; now: number }, Draft];
  /** The most a take costs near `price`. */
  takeFunds: [{ terms: OfferTerms; price: number; lots: number }, string];
  /** Checks the take a server prepared. */
  takeOffer: [
    {
      offer: OnchainOffer;
      lots: number;
      coins: OwnedCoin[];
      changeAddress: string;
      transactionHex: string;
      tick: Tick;
      now: number;
    },
    Draft & { contractAddress: string },
  ];
  cancelOffer: [{ offer: OnchainOffer }, Draft];
  /** Proofs are transactions that cannot be mined. They sign an order, its end, or the coins for a contract. */
  proveOrder: [{ order: NewOrder; coins: OwnedCoin[] }, Draft];
  proveCancel: [{ orderId: string; coins: OwnedCoin[] }, Draft];
  commitCoins: [Matched, Draft];
  /** Checks the transaction with which a server lets both sides fund a contract. */
  fundContract: [Matched, Draft];
  /** The price of `tick`, if the oracle signed it a short time ago. */
  signedPrice: [{ oraclePublicKey: string; tick: Tick; now: number }, number];
  /** What closing a contract early pays each side, and the transaction for the wallet of `side`. */
  closeContract: [
    { contract: MatchedContract; kind: MutualCloseKind; settlementPrice?: string; side: ContractSide },
    Draft & { payouts: Record<ContractSide, string> },
  ];
  /**
   * What one BCH changes hands for in a contract that starts at `price`, with the premium. All prices are in the
   * smallest unit of the currency, and `null` stands for none.
   */
  hedgePrice: [{ deal: Deal; price: number; premiumBps: number }, number | null];
  /** The same for whoever buys these options together and uses them. */
  optionPrice: [{ offers: OptionCoin[] }, number | null];
  /** The option that is the hedge somebody wants, with the usual premium unless they say another one. */
  marketHedge: [
    { wish: { satoshis: string; price: number; fallPercent: number; seconds: number; premiumBps?: number; endsEarly?: boolean } },
    HedgePreview,
  ];
  /** The hedge that an option is, if it is one. */
  readMarketHedge: [{ option: OptionCoin }, MarketHedge | null];
  /** Where the early end of a bought hedge stands at a `price`. `agedFrom` is from the server. */
  earlyState: [{ option: OptionCoin; agedFrom?: number; price?: number }, EarlyState | null];
  /** Prices of one BCH at which others write options too, farther and farther away. */
  roundPrices: [{ kind: 'call' | 'put'; price: number; count: number }, number[]];
  /** When options end that run for at least so many days. */
  usualEnd: [{ start: number; days: number }, number];
  /** About what the right is worth to trade `satoshis` at `strike` for one BCH, while it costs `price`. */
  usualPremium: [
    { kind: 'call' | 'put'; satoshis: string; strike: number; price: number; seconds: number },
    string,
  ];
  /** Canonical CashAddress, network, Electrum scripthash, and Nostr copy tag/key. */
  addressInfo: [{ address: string }, AddressInfo];
  /** Block height and expected hash that Electrum servers for `network` must match. */
  checkpoint: [{ network: Network }, { height: number; hash: string }];
  /** Verifies that an 80-byte raw block header matches the checkpoint for `network`. */
  verifyCheckpoint: [{ network: Network; headerHex: string }, true];
  /** Verifies a NIP-01 Nostr event's ID and BIP340 Schnorr signature. */
  verifyNostrEvent: [
    {
      id: string;
      pubkey: string;
      createdAt: number;
      kind: number;
      tags: string[][];
      content: string;
      sig: string;
    },
    true,
  ];
  /** Decodes and verifies a 320-byte contract terms blob. */
  contractFromTerms: [
    { termsHex: string; network: Network; expectedAddress?: string; nowMs: number },
    RecoveredContract,
  ];
  /** Parses a saved contract JSON file without trusting its funding or settlement fields. */
  contractFromFile: [{ text: string; nowMs: number }, RecoveredContract];
  /** Checks that a raw transaction pays the contract output with the exact required satoshis. */
  checkFundingTx: [{ contract: MatchedContract; txHex: string }, FundingCoinCheck];
  /** Checks whether a transaction spends `outpoint` and lists all plain P2SH32 outputs. */
  inspectTx: [{ txHex: string; network: Network; outpoint?: string }, InspectedTx];
  /** Verifies oracle signatures and scans contiguous price messages for settlement. */
  scanSettlement: [
    { contract: MatchedContract; messages: SignedPriceInput[]; cursor: number; nowMs: number },
    SettlementScanResult,
  ];
  /** Verifies the funding transaction and builds the settlement payout transaction. */
  buildSettlement: [
    { contract: MatchedContract; fundingTxHex: string; evaluation: SettlementEvaluation },
    BuiltSettlement,
  ];
  /** Experimental chipnet-only Delphi feed metadata (refused on mainnet). */
  delphiFeedInfo: [
    { network: Network; category: string; publisherPubkey: string },
    { category: string; publisherPubkey: string; lockingBytecode: string; address: string },
  ];
  /** Previews a chipnet-only experimental Delphi hedge contract and payout curve. */
  delphiPreview: [
    {
      network: Network;
      terms: {
        mode: 'hedge' | 'long';
        shortPayoutAddress: string;
        longPayoutAddress: string;
        shortPublicKey: string;
        longPublicKey: string;
        enableMutualRedemption?: boolean;
        nominalUnits: number;
        durationSeconds: number;
        lowMultiplier: number;
        highMultiplier: number;
      };
      feed: { category: string; publisherPubkey: string };
      snapshot: {
        timestamp: number;
        feeWord: number;
        sequence: number;
        priceCents: number;
        reserved: number;
        medianTime: number;
      };
      nowMs: number;
    },
    {
      contract: DelphiContract;
      curve: Array<{ priceCents: number; humanPrice: number; shortSats: string; longSats: string }>;
    },
  ];
  /** What each side gets when the contract ends at this price. */
  delphiPayouts: [
    { network: Network; contract: DelphiContract; priceCents: number },
    { shortSats: string; longSats: string },
  ];
  delphiBuildFunding: [
    { network: Network; contract: DelphiContract; wallet: OwnedCoin[]; changeAddress: string; prompt: string },
    Draft,
  ];
  delphiBuildSettlement: [
    {
      network: Network;
      feedConfig: { category: string; publisherPubkey: string };
      feed: {
        txid: string;
        vout: number;
        satoshis: string;
        tokenAmount: string;
        commitment: {
          timestamp: number;
          feeWord: number;
          sequence: number;
          priceCents: number;
          reserved: number;
          medianTime: number;
        };
      };
      items: Array<{ contract: DelphiContract; coin: Holding }>;
      medianTimePast: number;
      feeCoins: OwnedCoin[];
      keeperAddress: string;
      prompt: string;
    },
    | { needsSignature: false; txHex: string; txid: string; minerFee: string }
    | ({ needsSignature: true } & Draft),
  ];
  delphiBuildMutualClose: [
    {
      network: Network;
      contract: DelphiContract;
      coin: Holding;
      shortSats: string;
      longSats: string;
      prompt: string;
    },
    { request: string; txHex: string; minerFee: string },
  ];
}

export interface DelphiContract {
  contractAddress: string;
  feedCategory: string;
  feedPublisherPubkey: string;
  mode: 'hedge' | 'long';
  shortPayoutAddress: string;
  longPayoutAddress: string;
  shortMutualRedeemPublicKey: string;
  longMutualRedeemPublicKey: string;
  enableMutualRedemption: boolean;
  isSimpleHedge: boolean;
  startTimestamp: number;
  maturityTimestamp: number;
  startPriceCents: number;
  lowLiquidationPrice: number;
  highLiquidationPrice: number;
  /** In US cents, as the prices are. */
  nominalUnits: number;
  nominalUnitsXSatsPerBch: string;
  satsForNominalUnitsAtHighLiquidation: string;
  payoutSats: string;
  shortInputSatoshis: string;
  longInputSatoshis: string;
  feedFeeBufferSatoshis: string;
  minerCostSatoshis: string;
  requiredContractSatoshis: string;
  status: 'awaiting_funding' | 'funded' | 'settled' | 'voided';
  createdAtMs: number;
  fundingTxId?: string;
  fundingOutputIndex?: number;
  fundingSatoshis?: string;
  settlementTxId?: string;
  settlementKind?: 'liquidation' | 'maturity' | 'maturity_fallback' | 'mutual_redeem' | 'external';
  settlementPriceCents?: number;
  settlementError?: string;
  settledAtMs?: number;
}

/** Asks the core. Throws with its reason when it refuses. */
export type Core = <Name extends keyof Methods>(method: Name, params: Methods[Name][0]) => Methods[Name][1];

interface Exports {
  memory: WebAssembly.Memory;
  optn_alloc(length: number): number;
  optn_free(address: number, length: number): void;
  optn_call(address: number, length: number): bigint;
}

export async function startCore(wasm: BufferSource): Promise<Core> {
  const { instance } = await WebAssembly.instantiate(wasm);
  const { memory, optn_alloc, optn_free, optn_call } = instance.exports as unknown as Exports;
  return (method, params) => {
    const request = new TextEncoder().encode(JSON.stringify({ method, ...params }));
    const address = optn_alloc(request.length);
    new Uint8Array(memory.buffer).set(request, address);
    const packed = BigInt.asUintN(64, optn_call(address, request.length));
    optn_free(address, request.length);
    const [start, length] = [Number(packed >> 32n), Number(packed & 0xffff_ffffn)];
    const text = new TextDecoder().decode(new Uint8Array(memory.buffer, start, length));
    optn_free(start, length);
    const answer = JSON.parse(text) as { ok?: unknown; error?: string };
    if (answer.error !== undefined) throw new Error(answer.error);
    return answer.ok as never;
  };
}

let core: Promise<Core> | undefined;

/** Loads the core once, when a page first needs it. */
export function loadCore(): Promise<Core> {
  core ??= fetch(new URL('./optn.wasm', import.meta.url))
    .then((response) => {
      if (!response.ok) throw new Error(`The page could not load its core (HTTP ${response.status}).`);
      return response.arrayBuffer();
    })
    .then(startCore)
    .catch((error: unknown) => {
      core = undefined;
      throw error;
    });
  return core;
}
