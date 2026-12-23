/**
 * The Rust core (`crates/optn-wasm`) in the browser: it builds every transaction of an option from the terms this page
 * shows, so what the wallet signs never depends on what a server says. `npm run build:core` makes `optn.wasm`.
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
