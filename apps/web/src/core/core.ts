import type {
  ContractSide,
  MatchedContract,
  MutualCloseKind,
  NewOrder,
  OfferTerms,
  OnchainOffer,
  OraclePriceTick,
  P2POffer,
} from '../types';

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
}

/** The coin of an offer or an option, and what its script says. */
export interface OptionCoin {
  terms: OptionTerms;
  coin: Holding;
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

interface Methods {
  dollarTokens: [{ network: Network }, DollarToken[]];
  /** Where the test dollars wait, and how many one claim gives. */
  faucet: [{ network: Network }, { address: string; perClaim: string }];
  claimTestDollars: [{ coin: Holding; wallet: OwnedCoin[]; prompt: string }, Draft];
  offerOption: [
    { terms: OptionTerms; collateral: Assets; lots: number; wallet: OwnedCoin[]; prompt: string },
    Draft,
  ];
  takeOptions: [{ offers: OptionCoin[]; wallet: OwnedCoin[]; prompt: string }, Draft];
  exerciseOptions: [{ options: OptionCoin[]; holder: string; wallet: OwnedCoin[]; prompt: string }, Draft];
  cancelOptions: [{ terms: OptionTerms; coins: Holding[]; prompt: string }, Draft];
  /** The least the holder gets from a settlement at `time`. */
  holderShare: [{ terms: OptionTerms; collateral: Assets; time: number }, Assets];
  /** Swaps the strike for the collateral after the end: `payout` of it for the holder, the rest for `keeper`. */
  settleOption: [
    {
      terms: OptionTerms;
      holder: string;
      coin: Holding;
      payout: string;
      time: number;
      wallet: OwnedCoin[];
      keeper: string;
      prompt: string;
    },
    Draft,
  ];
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
  /** Prices of one BCH at which others write options too, farther and farther away. */
  roundPrices: [{ kind: 'call' | 'put'; price: number; count: number }, number[]];
  /** When options end that run for at least so many days. */
  usualEnd: [{ start: number; days: number }, number];
  /** About what the right is worth to trade `satoshis` at `strike` for one BCH, while it costs `price`. */
  usualPremium: [
    { kind: 'call' | 'put'; satoshis: string; strike: number; price: number; seconds: number },
    string,
  ];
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
