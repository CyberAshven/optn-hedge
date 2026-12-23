import fs from 'node:fs';
import {
  binToHex,
  decodeTransactionCommon,
  encodeTransaction,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  lockingBytecodeToCashAddress,
  secp256k1,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { parseExtendedJson } from '@wizardconnect/core';
import { createVirtualMachineBch2026 } from 'libauth-vm';
import { describe, expect, it } from 'vitest';
import {
  startCore,
  type Assets,
  type Draft,
  type Holding,
  type OptionCoin,
  type OptionTerms,
  type OwnedCoin,
} from './core';

const core = await startCore(fs.readFileSync(new URL('./optn.wasm', import.meta.url)));
const vm = createVirtualMachineBch2026(true);

interface Artifact {
  debug: { requires: Array<{ ip: number; message?: string }> };
}
const [optionArtifact, faucetArtifact] = ['option', 'faucet'].map((name) => {
  const url = new URL(`../../../../contracts/${name}.artifact.json`, import.meta.url);
  return JSON.parse(fs.readFileSync(url, 'utf8')) as Artifact;
});

interface Prepared {
  transaction: TransactionCommon;
  sourceOutputs: Array<Input & Output & { contract?: { redeemScript: Uint8Array } }>;
}
interface Unsigned extends Prepared {
  signers: Draft['signers'];
}

/** Runs one input: 'ok', or the message of the `require` that failed (or the VM's own error). */
function run({ transaction, sourceOutputs }: Prepared, artifact = optionArtifact, inputIndex = 0): string {
  const states = vm.debug({ inputIndex, sourceOutputs, transaction } as never) as Array<{ ip: number; error?: string }>;
  const verdict = vm.stateSuccess(states[states.length - 1] as never);
  if (verdict === true) return 'ok';
  const { requires } = artifact.debug;
  const failed = states.find((state) => state.error !== undefined);
  // A contract with one function leaves its last check on the stack.
  if (!failed) return requires[requires.length - 1].message ?? String(verdict);
  // The state that carries the error has already moved past the failing instruction.
  const named = requires.find((entry) => entry.message && (entry.ip === failed.ip - 1 || entry.ip === failed.ip));
  return named?.message ?? String(verdict);
}

/** The whole transaction: every script, every signature, token rules and standardness. */
const verify = (prepared: Prepared) => vm.verify(prepared as never);

const key = (seed: number) => {
  const priv = new Uint8Array(32).fill(seed);
  const pub = secp256k1.derivePublicKeyCompressed(priv) as Uint8Array;
  const lockingBytecode = Uint8Array.of(0x76, 0xa9, 0x14, ...hash160(pub), 0x88, 0xac);
  return { priv, pub, publicKey: binToHex(pub), lockingBytecode };
};
const writer = key(11);
const buyer = key(13);
const stranger = key(15);
const keys = [writer, buyer, stranger];

const T0 = 1_800_000_000;
const DAY = 86_400;
/** How long after its end an option can be settled. */
const WINDOW = 43_200;
const DOLLAR = `01${'cd'.repeat(31)}`;
const OTHER_TOKEN = `02${'cd'.repeat(31)}`;
const dollars = (amount: number, satoshis = 1_000): Assets => ({
  satoshis: String(satoshis),
  token: { category: DOLLAR, amount: String(amount) },
});
const sats = (satoshis: number): Assets => ({ satoshis: String(satoshis) });

const callTerms: OptionTerms = {
  writerPubkey: writer.publicKey,
  premiumSatoshis: '150000',
  offerEnd: T0 + DAY,
  expiry: T0 + 7 * DAY,
  strike: dollars(60_000),
};
/** Both kinds: the buyer may buy 1 BCH for $600, or sell 1 BCH for $400. */
const kinds = [
  { name: 'call', terms: callTerms, collateral: sats(100_000_000) },
  { name: 'put', terms: { ...callTerms, strike: sats(100_000_000) }, collateral: dollars(40_000, 2_000) },
];

let coinCount = 0;
/** A coin nobody has seen before. */
function coin(assets: Assets): Holding {
  coinCount += 1;
  return { ...assets, txid: coinCount.toString(16).padStart(64, '0'), vout: 1 };
}
const owned = (owner: { publicKey: string }, assets: Assets): OwnedCoin => ({
  ...coin(assets),
  publicKey: owner.publicKey,
});
/** Enough of everything. */
const wallet = (owner: { publicKey: string }) => [
  owned(owner, sats(250_000_000)),
  owned(owner, dollars(50_000)),
  owned(owner, dollars(30_000)),
];

function prepare(draft: Draft): Unsigned {
  const request = parseExtendedJson(draft.request) as { transaction: string; sourceOutputs: Prepared['sourceOutputs'] };
  const transaction = decodeTransactionCommon(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  return { transaction, sourceOutputs: request.sourceOutputs, signers: draft.signers };
}

/** Signs what the draft asks for the way wallets do, after an optional change that may name more inputs to sign. */
function sign(
  draft: Draft | Unsigned,
  change?: (prepared: Prepared) => Draft['signers'] | void,
  signer?: typeof writer,
): Prepared {
  const prepared = 'request' in draft ? prepare(draft) : draft;
  const outpoint = (index: number) => {
    const { outpointTransactionHash, outpointIndex } = prepared.sourceOutputs[index];
    return `${binToHex(outpointTransactionHash)}:${outpointIndex}`;
  };
  const named = ([index, publicKey]: [number, string]) => ({ coin: outpoint(index), publicKey });
  const signers = prepared.signers.map(named);
  signers.push(...(change?.(prepared) ?? []).map(named));
  const { transaction, sourceOutputs } = prepared;
  const inputs = [...transaction.inputs];
  for (const { coin: signed, publicKey } of signers) {
    const inputIndex = sourceOutputs.findIndex((_, index) => outpoint(index) === signed);
    const owner = signer ?? keys.find((entry) => entry.publicKey === publicKey)!;
    const source = sourceOutputs[inputIndex];
    const digest = hash256(
      generateSigningSerializationBCH(
        { inputIndex, sourceOutputs, transaction },
        {
          coveredBytecode: source.contract?.redeemScript ?? source.lockingBytecode,
          signingSerializationType: Uint8Array.of(0x41),
        },
      ),
    );
    const signature = [...(secp256k1.signMessageHashSchnorr(owner.priv, digest) as Uint8Array), 0x41];
    const placeholder = `41${'00'.repeat(65)}`;
    const unlockingBytecode = source.contract
      ? hexToBin(binToHex(source.unlockingBytecode).replace(placeholder, `41${binToHex(Uint8Array.from(signature))}`))
      : Uint8Array.of(65, ...signature, 33, ...owner.pub);
    inputs[inputIndex] = { ...inputs[inputIndex], unlockingBytecode };
  }
  return { transaction: { ...transaction, inputs }, sourceOutputs };
}

function holding({ transaction }: Prepared, vout: number): Holding {
  const { valueSatoshis, token } = transaction.outputs[vout];
  return {
    txid: binToHex(hash256(encodeTransaction(transaction)).reverse()),
    vout,
    satoshis: String(valueSatoshis),
    ...(token && { token: { category: binToHex(token.category), amount: String(token.amount) } }),
  };
}

const prompt = 'test';
const takeOf = (...offers: OptionCoin[]) => core('takeOptions', { offers, wallet: wallet(buyer), prompt });
const exerciseOf = (...options: OptionCoin[]) =>
  core('exerciseOptions', { options, holder: buyer.publicKey, wallet: wallet(buyer), prompt });
const amountOf = ({ satoshis, token }: Assets) => token?.amount ?? satoshis;
/** A stranger settles the option so many seconds after its end, for no more than they have to give the holder. */
const settleOf = ({ terms, coin: held }: OptionCoin, seconds: number, payout?: string) => {
  const time = terms.expiry + seconds;
  return core('settleOption', {
    terms,
    holder: buyer.publicKey,
    coin: held,
    payout: payout ?? amountOf(core('holderShare', { terms, collateral: held, time })),
    time,
    wallet: wallet(stranger),
    keeper: stranger.publicKey,
    prompt,
  });
};

/** What the transaction pays to a key. */
const paidTo = ({ transaction }: Prepared, { lockingBytecode }: typeof writer) => {
  const outputs = transaction.outputs.filter((output) => binToHex(output.lockingBytecode) === binToHex(lockingBytecode));
  const sum = (amounts: bigint[]) => amounts.reduce((total, amount) => total + amount, 0n);
  return {
    satoshis: sum(outputs.map((output) => output.valueSatoshis)),
    tokens: sum(outputs.map((output) => output.token?.amount ?? 0n)),
  };
};

const output = (index: number, edit: (output: Output) => void) => (prepared: Prepared) => {
  const changed = { ...prepared.transaction.outputs[index] };
  edit(changed);
  prepared.transaction = {
    ...prepared.transaction,
    outputs: prepared.transaction.outputs.map((other, at) => (at === index ? changed : other)),
  };
};
const value = (index: number, by: bigint) =>
  output(index, (changed) => {
    changed.valueSatoshis += by;
  });
const address = (index: number, to = stranger) =>
  output(index, (changed) => {
    changed.lockingBytecode = to.lockingBytecode;
  });
const tokens = (index: number, by: bigint) =>
  output(index, (changed) => {
    changed.token = { ...changed.token!, amount: changed.token!.amount + by };
  });
const category = (index: number, amount?: bigint) =>
  output(index, (changed) => {
    changed.token = { category: hexToBin(OTHER_TOKEN), amount: amount ?? changed.token!.amount };
  });
const noTokens = (index: number) =>
  output(index, (changed) => {
    delete changed.token;
  });
const locktime = (time: number) => (prepared: Prepared) => {
  prepared.transaction = { ...prepared.transaction, locktime: time };
};
const finalSequence = (prepared: Prepared) => {
  const [first, ...rest] = prepared.transaction.inputs;
  prepared.transaction = { ...prepared.transaction, inputs: [{ ...first, sequenceNumber: 0xffff_ffff }, ...rest] };
};
/** Changes the head of the contract's input, up to its redeem script. */
const argument = (from: string, to: string) => (prepared: Prepared) => {
  const input = prepared.transaction.inputs[0];
  const unlocking = binToHex(input.unlockingBytecode);
  if (!unlocking.startsWith(from)) throw new Error('unexpected argument');
  prepared.transaction.inputs[0] = { ...input, unlockingBytecode: hexToBin(to + unlocking.slice(from.length)) };
};

/** Somebody else's coin in front, and with `outputs` two of theirs as well. The option's coin is then the second input. */
const behind = (outputs: boolean) => (prepared: Prepared) => {
  const { transaction, sourceOutputs } = prepared;
  const theirs: Output = { lockingBytecode: stranger.lockingBytecode, valueSatoshis: 1_000n };
  const input: Input = {
    outpointTransactionHash: new Uint8Array(32).fill(0xdd),
    outpointIndex: 0,
    sequenceNumber: 0,
    unlockingBytecode: new Uint8Array(),
  };
  prepared.transaction = {
    ...transaction,
    inputs: [input, ...transaction.inputs],
    outputs: outputs ? [theirs, theirs, ...transaction.outputs] : transaction.outputs,
  };
  prepared.sourceOutputs = [{ ...input, ...theirs, valueSatoshis: 5_000n }, ...sourceOutputs];
};
/** A second coin of the same option next to the first, and nothing that would pay for it. */
const twin = (prepared: Prepared) => {
  const outpointTransactionHash = new Uint8Array(32).fill(0xee);
  const double = <T>([first, ...rest]: T[]) => [first, { ...first, outpointTransactionHash }, ...rest];
  prepared.transaction = { ...prepared.transaction, inputs: double(prepared.transaction.inputs) };
  prepared.sourceOutputs = double(prepared.sourceOutputs);
};

/** Two drafts of one option each in one transaction. The coins of the options come first, with their outputs in place. */
function join(...drafts: [Draft, Draft]): Unsigned {
  const [first, second] = drafts.map(prepare);
  const merge = <T>(a: T[], b: T[], count: number) =>
    [a.slice(0, count), b.slice(0, count), a.slice(count), b.slice(count)].flat();
  const { inputs } = first.transaction;
  const signers = [
    ...first.signers.map(([index, key]) => [index && index + 1, key] as [number, string]),
    ...second.signers.map(([index, key]) => [index ? index + inputs.length : 1, key] as [number, string]),
  ];
  return {
    transaction: {
      ...first.transaction,
      inputs: merge(inputs, second.transaction.inputs, 1),
      outputs: merge(first.transaction.outputs, second.transaction.outputs, 2),
      locktime: Math.max(first.transaction.locktime, second.transaction.locktime),
    },
    sourceOutputs: merge(first.sourceOutputs, second.sourceOutputs, 1),
    signers,
  };
}

/** The redeem script a draft asks the wallet to sign. */
const redeemScript = (draft: Draft) => prepare(draft).sourceOutputs[0].contract!.redeemScript;
/** The bytes that push a script of more than 255 bytes. */
const pushOf = (script: Uint8Array) => `4d${binToHex(Uint8Array.of(script.length & 0xff, script.length >> 8))}`;

describe.each(kinds)('a $name without an oracle', (kind) => {
  const { terms, collateral, name } = kind;
  const isCall = name === 'call';
  const posted = sign(core('offerOption', { terms, collateral, lots: 2, wallet: wallet(writer), prompt }));
  const offer = { terms, coin: holding(posted, 1) };
  const taken = sign(takeOf(offer));
  const option = { terms, coin: holding(taken, 0) };
  const cancel = core('cancelOptions', { terms, coins: [offer.coin], prompt });
  const scripts = [redeemScript(cancel), redeemScript(exerciseOf(option))];

  /** The same input for a coin in the other state: an offer in the place of an option, or the reverse. */
  const otherState = (prepared: Prepared) => {
    const [input, ...inputs] = prepared.transaction.inputs;
    const [source, ...sources] = prepared.sourceOutputs;
    const change = (unlocking: Uint8Array) => {
      const hex = binToHex(unlocking);
      const at = scripts.findIndex((script) => hex.endsWith(binToHex(script)));
      const head = hex.slice(0, -2 * (scripts[at].length + 3));
      const script = scripts[1 - at];
      return { script, unlockingBytecode: hexToBin(head + pushOf(script) + binToHex(script)) };
    };
    const { script, unlockingBytecode } = change(input.unlockingBytecode);
    const lockingBytecode = Uint8Array.of(0xaa, 0x20, ...hash256(script), 0x87);
    prepared.transaction = { ...prepared.transaction, inputs: [{ ...input, unlockingBytecode }, ...inputs] };
    const contract = source.contract && { redeemScript: script };
    prepared.sourceOutputs = [{ ...source, unlockingBytecode, lockingBytecode, contract }, ...sources];
  };
  /** What the strike has to be, in output 0, whoever delivers it. */
  const checkStrike = (changed: (change: (prepared: Prepared) => void) => string) => {
    expect(changed(value(0, 1n))).toBe('ok');
    expect(changed(value(0, -1n))).toBe('strike value');
    expect(changed(address(0))).toBe('strike address');
    if (isCall) {
      expect(changed(tokens(0, 1n))).toBe('ok');
      expect(changed(tokens(0, -1n))).toBe('strike tokens');
      expect(changed(category(0))).toBe('strike category');
      expect(changed(noTokens(0))).toBe('strike category');
    } else {
      expect(changed(category(0, 5n))).toBe('strike category');
    }
  };
  /** What the writer has after somebody delivered the strike. */
  const strikePaid = isCall ? { satoshis: 1_000n, tokens: 60_000n } : { satoshis: 100_000_000n, tokens: 0n };

  it('is written, bought and exercised', () => {
    expect(verify(posted)).toBe(true);
    expect(holding(posted, 0)).toMatchObject(collateral);
    expect(offer.coin).toMatchObject(collateral);

    expect(verify(taken)).toBe(true);
    expect(option.coin).toMatchObject(collateral);
    expect(paidTo(taken, writer)).toEqual({ satoshis: 150_000n, tokens: 0n });

    const exercised = sign(exerciseOf(option));
    expect(verify(exercised)).toBe(true);
    expect(paidTo(exercised, writer)).toEqual(strikePaid);
    // The call's buyer keeps 20,000 of the 80,000 they brought; the put's buyer gets the 40,000.
    expect(paidTo(exercised, buyer).tokens).toBe(isCall ? 20_000n : 40_000n);
  });

  it('is cancelled by the writer, and only while nobody bought it', () => {
    expect(verify(sign(cancel))).toBe(true);
    expect(paidTo(sign(cancel), writer).tokens).toBe(isCall ? 0n : 40_000n);
    expect(run(sign(cancel, undefined, stranger))).toBe('writer signature');
    expect(run(sign(cancel, otherState))).toBe('already bought');
  });

  it('is only bought for the premium, with the collateral untouched', () => {
    const take = takeOf(offer);
    const changed = (change: (prepared: Prepared) => void) => run(sign(take, change));
    expect(changed(value(1, 0n))).toBe('ok');
    expect(changed(value(1, 1n))).toBe('ok');
    expect(changed(value(1, -1n))).toBe('premium value');
    expect(changed(address(1))).toBe('premium address');
    expect(changed(category(1, 5n))).toBe('premium carries a token');
    expect(changed(value(0, -1n))).toBe('collateral value');
    expect(changed(value(0, 1n))).toBe('collateral value');
    expect(changed(address(0))).toBe('option script');
    if (isCall) {
      expect(changed(category(0, 5n))).toBe('collateral category');
    } else {
      expect(changed(tokens(0, -1n))).toBe('collateral tokens');
      expect(changed(category(0))).toBe('collateral category');
      expect(changed(noTokens(0))).toBe('collateral category');
    }
    expect(changed(argument(`21${buyer.publicKey}`, `20${buyer.publicKey.slice(2)}`))).toBe('buyer key length');
    expect(changed(argument(`21${buyer.publicKey}`, `21${stranger.publicKey}`))).toBe('option script');
    expect(changed(otherState)).toBe('already bought');
  });

  it('is only bought with a coin of the buyer behind all others', () => {
    const take = takeOf(offer);
    const add = (owner: typeof writer) => (prepared: Prepared) => {
      const outpointTransactionHash = new Uint8Array(32).fill(0xcc);
      const [input] = prepared.transaction.inputs.slice(-1);
      const [source] = prepared.sourceOutputs.slice(-1);
      const { lockingBytecode } = owner;
      const inputs = [...prepared.transaction.inputs, { ...input, outpointTransactionHash }];
      prepared.transaction = { ...prepared.transaction, inputs };
      prepared.sourceOutputs = [...prepared.sourceOutputs, { ...source, outpointTransactionHash, lockingBytecode }];
    };
    expect(run(sign(take, add(buyer)))).toBe('ok');
    expect(run(sign(take, add(stranger)))).toBe('buyer coin');
    const { transaction, sourceOutputs } = prepare(take);
    const alone = { ...transaction, inputs: transaction.inputs.slice(0, 1) };
    expect(run({ transaction: alone, sourceOutputs: sourceOutputs.slice(0, 1) })).toBe('buyer coin');
  });

  it('is only exercised by the holder, for the whole strike', () => {
    const exercise = exerciseOf(option);
    expect(run(sign(exercise, undefined, stranger))).toBe('holder signature');
    expect(run(sign(exercise, undefined, writer))).toBe('holder signature');
    checkStrike((change) => run(sign(exercise, change)));
    // While nobody bought it there is no key that could sign.
    expect(run(sign(exercise, otherState))).toBe('holder signature');
  });

  it('is settled by anybody after its end, for a share of the holder that falls with time', () => {
    const all = BigInt(amountOf(collateral));
    const shares = [
      [0, all],
      [WINDOW / 2, all / 4n],
      [(WINDOW * 9) / 10, all / 100n],
      [WINDOW - 1, isCall ? 546n : 1n],
    ] as const;
    for (const [seconds, share] of shares) {
      const settle = settleOf(option, seconds);
      expect(settle.signers.every(([, publicKey]) => publicKey === stranger.publicKey)).toBe(true);
      const settled = sign(settle);
      expect(settled.transaction.locktime).toBe(terms.expiry + seconds);
      expect(verify(settled)).toBe(true);
      expect(paidTo(settled, writer)).toEqual(strikePaid);
      const paid = paidTo(settled, buyer);
      expect(isCall ? paid.satoshis : paid.tokens).toBe(share);
    }
    // Whoever does it may give the holder more, up to everything.
    expect(verify(sign(settleOf(option, WINDOW / 2, String(all))))).toBe(true);
  });

  it('is only settled for the whole strike and the share of that moment', () => {
    const settle = settleOf(option, WINDOW / 2);
    const changed = (change: (prepared: Prepared) => void) => run(sign(settle, change));
    checkStrike(changed);
    expect(changed(address(1))).toBe('share address');
    expect(changed(value(1, 1n))).toBe('ok');
    if (isCall) {
      expect(changed(value(1, -1n))).toBe('share value');
      expect(changed(category(1, 5n))).toBe('share category');
    } else {
      expect(changed(tokens(1, 1n))).toBe('ok');
      expect(changed(tokens(1, -1n))).toBe('share tokens');
      expect(changed(category(1))).toBe('share category');
      expect(changed(noTokens(1))).toBe('share category');
      // A quarter of the 2,000 sats under the tokens.
      expect(changed(value(1, -500n))).toBe('ok');
      expect(changed(value(1, -501n))).toBe('share value');
    }

    const half = terms.expiry + WINDOW / 2;
    expect(changed(locktime(half + 1))).toBe('ok');
    expect(changed(locktime(half - 1))).toBe(isCall ? 'share value' : 'share tokens');
    expect(changed(finalSequence)).toBe('not over yet');
    expect(changed(otherState)).toBe('not bought');
    const everything = settleOf(option, 0, amountOf(collateral));
    const at = (time: number) => run(sign(everything, locktime(time)));
    expect(at(terms.expiry)).toBe('ok');
    expect(at(terms.expiry - 1)).toBe('not over yet');
    expect(at(terms.expiry + WINDOW - 1)).toBe('ok');
    expect(at(terms.expiry + WINDOW)).toBe('too late to settle');
    // The square of a negative time is as large as that of a positive one.
    expect(at(terms.expiry + 2 * WINDOW)).toBe('too late to settle');
  });

  it('adds up for the largest amounts there are', () => {
    const most = isCall ? sats(21e14) : { ...collateral, token: { category: DOLLAR, amount: String(2n ** 63n - 1n) } };
    const largest = { terms, coin: coin(most) };
    const settle = settleOf(largest, WINDOW / 2);
    expect(run(sign(settle))).toBe('ok');
    const less = isCall ? value(1, -1n) : tokens(1, -1n);
    expect(run(sign(settle, less))).toBe(isCall ? 'share value' : 'share tokens');
  });

  it('is paid for in the outputs of its own place', () => {
    const drafts: Array<[string, Draft, string]> = [
      ['take', takeOf(offer), 'option script'],
      ['exercise', exerciseOf(option), 'strike address'],
      ['settle', settleOf(option, WINDOW / 2), 'strike address'],
      ['unsold', core('reclaimOption', { terms, coin: offer.coin }), 'invalid transaction output index'],
      [
        'unused',
        core('reclaimOption', { terms, coin: option.coin, holder: buyer.publicKey }),
        'invalid transaction output index',
      ],
    ];
    for (const [does, draft, reason] of drafts) {
      // The second input looks at the third and fourth output.
      expect([does, run(sign(draft, behind(true)), optionArtifact, 1)]).toEqual([does, 'ok']);
      expect(run(sign(draft, behind(false)), optionArtifact, 1)).toContain(reason);
      // An equal option next to it needs a payment of its own.
      const both = sign(draft, (prepared) => {
        twin(prepared);
        return does === 'exercise' ? [[1, buyer.publicKey]] : [];
      });
      expect([does, run(both)]).toEqual([does, 'ok']);
      expect(run(both, optionArtifact, 1)).toContain(reason);
    }
  });

  it('goes home after its time, and not before', () => {
    const stages = [
      { held: offer.coin, end: terms.offerEnd },
      { held: option.coin, holder: buyer.publicKey, end: terms.expiry + WINDOW },
    ];
    for (const { held, holder, end } of stages) {
      const reclaim = core('reclaimOption', { terms, coin: held, ...(holder && { holder }) });
      expect(reclaim.signers).toEqual([]);
      const changed = (change: (prepared: Prepared) => void) => run(sign(reclaim, change));
      expect(prepare(reclaim).transaction.locktime).toBe(end);
      expect(verify(sign(reclaim))).toBe(true);
      expect(changed(locktime(end + 1))).toBe('ok');
      expect(changed(locktime(end - 1))).toBe('not over yet');
      expect(changed(locktime(499_999_999))).toBe('not over yet');
      expect(changed(finalSequence)).toBe('not over yet');
      const spare = 1_000n - BigInt(reclaim.minerFee);
      expect(spare).toBeGreaterThan(300n);
      expect(changed(value(0, -spare))).toBe('ok');
      expect(changed(value(0, -spare - 1n))).toBe('return value');
      expect(changed(address(0))).toBe('return address');
      if (isCall) {
        expect(changed(category(0, 5n))).toBe('return category');
      } else {
        expect(changed(tokens(0, -1n))).toBe('return tokens');
        expect(changed(noTokens(0))).toBe('return category');
      }
    }
    // The end of the offer says nothing about an option somebody holds.
    expect(run(sign(core('reclaimOption', { terms, coin: offer.coin }), otherState))).toBe('not over yet');
  });
});

describe('several options in one transaction', () => {
  const [call, put] = kinds;
  const coinsOf = ({ terms, collateral }: (typeof kinds)[number], count: number): OptionCoin[] =>
    Array.from({ length: count }, () => ({ terms, coin: coin(collateral) }));

  it('are bought, used and settled with one signature', () => {
    const offers = [...coinsOf(call, 1), ...coinsOf(put, 1)];
    const taken = sign(takeOf(...offers));
    expect(verify(taken)).toBe(true);
    expect(paidTo(taken, writer)).toEqual({ satoshis: 300_000n, tokens: 0n });
    const options = offers.map(({ terms }, index) => ({ terms, coin: holding(taken, 2 * index) }));
    const used = sign(exerciseOf(...options));
    expect(verify(used)).toBe(true);
    expect(paidTo(used, writer)).toEqual({ satoshis: 100_001_000n, tokens: 60_000n });
    // The dollars of the put go into the strike of the call, next to a coin with 50,000 of the buyer.
    expect(paidTo(used, buyer).tokens).toBe(40_000n + 50_000n - 60_000n);
    const settled = sign(join(settleOf(options[0], 600), settleOf(options[1], 600)));
    expect(verify(settled)).toBe(true);
    expect(paidTo(settled, writer)).toEqual({ satoshis: 100_001_000n, tokens: 60_000n });
  });

  it('are twenty at most, and that many still work', () => {
    const small = {
      ...call,
      terms: { ...call.terms, premiumSatoshis: '1000', strike: dollars(100) },
      collateral: sats(10_000),
    };
    const lots = coinsOf(small, 21);
    const cancelOf = (offers: OptionCoin[]) =>
      core('cancelOptions', { terms: small.terms, coins: offers.map((offer) => offer.coin), prompt });
    const twenty = lots.slice(1);
    for (const draft of [takeOf(...twenty), exerciseOf(...twenty), cancelOf(twenty)]) {
      expect(verify(sign(draft))).toBe(true);
    }
    for (const build of [() => takeOf(...lots), () => exerciseOf(...lots), () => cancelOf(lots)]) {
      expect(build).toThrow('One transaction is for 1 to 20 options');
    }
  });

  it('each need a payment of their own, whatever is done with them', () => {
    // The premium of the put on offer and the strike of the call that is settled go to the same writer.
    const both = () => join(settleOf(coinsOf(call, 1)[0], 600), takeOf(...coinsOf(put, 1)));
    const runBoth = (change?: (prepared: Prepared) => void) => {
      const prepared = sign(both(), change);
      return [run(prepared), run(prepared, optionArtifact, 1)];
    };
    expect(verify(sign(both()))).toBe(true);
    expect(runBoth(value(0, -1n))).toEqual(['strike value', 'ok']);
    expect(runBoth(address(1))).toEqual(['share address', 'ok']);
    expect(runBoth(address(2))).toEqual(['ok', 'option script']);
    expect(runBoth(value(3, -1n))).toEqual(['ok', 'premium value']);
  });
});

describe('the test dollars', () => {
  const faucet = core('faucet', { network: 'chipnet' });
  const supply: Holding = { ...dollars(5_000_000), txid: 'ab'.repeat(32), vout: 1 };
  const claim = core('claimTestDollars', { coin: supply, wallet: wallet(buyer), prompt });
  const changed = (change: (prepared: Prepared) => void) => run(sign(claim, change), faucetArtifact);

  it('go to whoever asks, one share at a time', () => {
    const claimed = sign(claim);
    expect(verify(claimed)).toBe(true);
    expect(paidTo(claimed, buyer).tokens).toBe(BigInt(faucet.perClaim));
    const { lockingBytecode } = claimed.transaction.outputs[0];
    expect(lockingBytecodeToCashAddress({ bytecode: lockingBytecode, prefix: 'bchtest' })).toMatchObject({
      address: faucet.address,
    });
    expect(changed(tokens(0, -1n))).toBe('claim too large');
    expect(changed(tokens(0, 1n))).toBe('ok');
  });

  it('stay in the faucet otherwise', () => {
    expect(changed(address(0))).toBe('faucet script');
    expect(changed(value(0, -1n))).toBe('faucet value');
    expect(changed(category(0))).toBe('faucet category');
    expect(changed(noTokens(0))).toBe('faucet category');
  });
});

describe('the core', () => {
  it('says why it refuses', () => {
    const [call] = kinds;
    const poor = [owned(writer, sats(5_000))];
    const offer = { terms: call.terms, collateral: call.collateral, lots: 1, wallet: poor, prompt };
    expect(() => core('offerOption', offer)).toThrow(/does not hold enough BCH: \d+ sats are missing/);
    expect(() => core('faucet', { network: 'mainnet' })).toThrow('no test dollars on mainnet');
    expect(core('dollarTokens', { network: 'mainnet' })).toEqual([]);
  });
});
