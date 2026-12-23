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
import { startCore, type Assets, type Draft, type Holding, type OptionTerms, type OwnedCoin } from './core';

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
function coin(owner: { publicKey: string }, assets: Assets): OwnedCoin {
  coinCount += 1;
  return { ...assets, txid: coinCount.toString(16).padStart(64, '0'), vout: 1, publicKey: owner.publicKey };
}
/** Enough of everything. */
const wallet = (owner: { publicKey: string }) => [
  coin(owner, sats(250_000_000)),
  coin(owner, dollars(50_000)),
  coin(owner, dollars(30_000)),
];

function prepare(draft: Draft): Prepared {
  const request = parseExtendedJson(draft.request) as { transaction: string; sourceOutputs: Prepared['sourceOutputs'] };
  const transaction = decodeTransactionCommon(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  return { transaction, sourceOutputs: request.sourceOutputs };
}

/** Signs what the draft asks for the way wallets do, after an optional change that may name more inputs to sign. */
function sign(draft: Draft, change?: (prepared: Prepared) => Draft['signers'] | void, signer?: typeof writer): Prepared {
  const prepared = prepare(draft);
  const outpoint = (index: number) => {
    const { outpointTransactionHash, outpointIndex } = prepared.sourceOutputs[index];
    return `${binToHex(outpointTransactionHash)}:${outpointIndex}`;
  };
  const named = ([index, publicKey]: [number, string]) => ({ coin: outpoint(index), publicKey });
  const signers = draft.signers.map(named);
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
const offerOf = ({ terms, collateral }: (typeof kinds)[number]) =>
  sign(core('offerOption', { terms, collateral, lots: 2, wallet: wallet(writer), prompt }));
const takeOf = (terms: OptionTerms, offer: Holding) =>
  core('takeOption', { terms, coin: offer, wallet: wallet(buyer), prompt });
const exerciseOf = (terms: OptionTerms, option: Holding) =>
  core('exerciseOption', { terms, holder: buyer.publicKey, coin: option, wallet: wallet(buyer), prompt });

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
/** The same transaction with the contract's coin as its second input. */
const secondInput = (prepared: Prepared) => {
  const swap = <T>([first, second, ...rest]: T[]) => [second, first, ...rest];
  prepared.transaction = { ...prepared.transaction, inputs: swap(prepared.transaction.inputs) };
  prepared.sourceOutputs = swap(prepared.sourceOutputs);
};

/** Adds a second coin of the same option next to the first, and nothing that would pay for it. */
const twin = (prepared: Prepared) => {
  const outpointTransactionHash = new Uint8Array(32).fill(0xee);
  const double = <T>([first, ...rest]: T[]) => [first, { ...first, outpointTransactionHash }, ...rest];
  prepared.transaction = { ...prepared.transaction, inputs: double(prepared.transaction.inputs) };
  prepared.sourceOutputs = double(prepared.sourceOutputs);
};

describe.each(kinds)('a $name without an oracle', (kind) => {
  const { terms, collateral, name } = kind;
  const isCall = name === 'call';
  const posted = offerOf(kind);
  const offer = holding(posted, 1);
  const taken = sign(takeOf(terms, offer));
  const option = holding(taken, 0);

  it('is written, bought and exercised', () => {
    expect(verify(posted)).toBe(true);
    expect(holding(posted, 0)).toMatchObject(collateral);
    expect(offer).toMatchObject(collateral);

    expect(verify(taken)).toBe(true);
    expect(option).toMatchObject(collateral);
    expect(paidTo(taken, writer)).toEqual({ satoshis: 150_000n, tokens: 0n });

    const exercised = sign(exerciseOf(terms, option));
    expect(verify(exercised)).toBe(true);
    expect(paidTo(exercised, writer)).toEqual(
      isCall ? { satoshis: 1_000n, tokens: 60_000n } : { satoshis: 100_000_000n, tokens: 0n },
    );
    // The call's buyer keeps 20,000 of the 80,000 they brought; the put's buyer gets the 40,000.
    expect(paidTo(exercised, buyer).tokens).toBe(isCall ? 20_000n : 40_000n);
  });

  it('is cancelled by the writer, and only while nobody bought it', () => {
    const cancel = core('cancelOption', { terms, coin: offer, prompt });
    expect(verify(sign(cancel))).toBe(true);
    expect(paidTo(sign(cancel), writer).tokens).toBe(isCall ? 0n : 40_000n);
    expect(run(sign(cancel, undefined, stranger))).not.toBe('ok');

    // The same input for the bought option: the script knows its holder now.
    const bought = sign(cancel, (prepared) => {
      const script = binToHex(redeemScript(exerciseOf(terms, option)));
      const { redeemScript: old } = prepared.sourceOutputs[0].contract!;
      prepared.sourceOutputs[0] = {
        ...prepared.sourceOutputs[0],
        lockingBytecode: taken.transaction.outputs[0].lockingBytecode,
        unlockingBytecode: hexToBin(
          binToHex(prepared.sourceOutputs[0].unlockingBytecode)
            .replace(binToHex(old), script)
            .replace(pushOf(old), pushOf(hexToBin(script))),
        ),
        contract: { redeemScript: hexToBin(script) },
      };
    });
    expect(run(bought)).toBe('already bought');
  });

  it('is only bought for the premium, with the collateral untouched', () => {
    const take = takeOf(terms, offer);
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
    expect(run(sign(take, secondInput), optionArtifact, 1)).toBe('option input index');
    // Somebody else's coin where the buyer's has to be.
    const foreign = (prepared: Prepared) => {
      prepared.sourceOutputs[1] = { ...prepared.sourceOutputs[1], lockingBytecode: stranger.lockingBytecode };
    };
    expect(changed(foreign)).toBe('buyer coin');
    expect(changed(argument(`21${buyer.publicKey}`, `20${buyer.publicKey.slice(2)}`))).toBe('buyer key length');
    expect(changed(argument(`21${buyer.publicKey}`, `21${stranger.publicKey}`))).toBe('option script');
  });

  it('is only exercised by the holder, for the whole strike', () => {
    const exercise = exerciseOf(terms, option);
    const changed = (change: (prepared: Prepared) => void) => run(sign(exercise, change));
    expect(run(sign(exercise, undefined, stranger))).not.toBe('ok');
    expect(run(sign(exercise, undefined, writer))).not.toBe('ok');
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
    expect(run(sign(exercise, secondInput), optionArtifact, 1)).toBe('option input index');
  });

  it('is not bought twice', () => {
    const again = core('takeOption', { terms, coin: option, wallet: wallet(stranger), prompt });
    const bought = sign(again, (prepared) => {
      const script = redeemScript(exerciseOf(terms, option));
      const unlocking = `21${stranger.publicKey}00${pushOf(script)}${binToHex(script)}`;
      prepared.sourceOutputs[0].lockingBytecode = taken.transaction.outputs[0].lockingBytecode;
      prepared.transaction.inputs[0] = { ...prepared.transaction.inputs[0], unlockingBytecode: hexToBin(unlocking) };
    });
    expect(run(bought)).toBe('already bought');
  });

  it('needs a payment of its own, also next to an equal one', () => {
    const both = (draft: Draft, signers: Draft['signers'] = []) => {
      const prepared = sign(draft, (doubled) => {
        twin(doubled);
        return signers;
      });
      return [0, 1].map((index) => run(prepared, optionArtifact, index));
    };
    expect(both(exerciseOf(terms, option), [[1, buyer.publicKey]])).toEqual(['ok', 'option input index']);
    const unsold = core('reclaimOption', { terms, coin: offer });
    const unused = core('reclaimOption', { terms, coin: option, holder: buyer.publicKey });
    for (const reclaim of [unsold, unused]) expect(both(reclaim)).toEqual(['ok', 'option input index']);
    // A purchase wants a coin of the buyer where the second one is.
    expect(both(takeOf(terms, offer))).toEqual(['buyer coin', 'option input index']);
  });

  it('goes home after its end, and not before', () => {
    const stages = [
      { coin: offer, end: terms.offerEnd },
      { coin: option, holder: buyer.publicKey, end: terms.expiry },
    ];
    for (const { coin: held, holder, end } of stages) {
      const reclaim = core('reclaimOption', { terms, coin: held, ...(holder && { holder }) });
      expect(reclaim.signers).toEqual([]);
      const changed = (change: (prepared: Prepared) => void) => run(sign(reclaim, change));
      const locktime = (time: number) => (prepared: Prepared) => {
        prepared.transaction = { ...prepared.transaction, locktime: time };
      };
      expect(prepare(reclaim).transaction.locktime).toBe(end);
      expect(verify(sign(reclaim))).toBe(true);
      expect(changed(locktime(end + 1))).toBe('ok');
      expect(changed(locktime(end - 1))).toBe('not over yet');
      expect(changed(locktime(499_999_999))).toBe('not over yet');
      expect(
        changed((prepared) => {
          prepared.transaction.inputs[0].sequenceNumber = 0xffff_ffff;
        }),
      ).toBe('not over yet');
      const spare = 1_000n - BigInt(reclaim.minerFee);
      expect(spare).toBeGreaterThan(400n);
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
    const early = core('reclaimOption', { terms, coin: option, holder: buyer.publicKey });
    const locktime = (prepared: Prepared) => {
      prepared.transaction = { ...prepared.transaction, locktime: terms.offerEnd };
    };
    expect(run(sign(early, locktime))).toBe('not over yet');
  });
});

/** The redeem script a draft asks the wallet to sign. */
const redeemScript = (draft: Draft) => prepare(draft).sourceOutputs[0].contract!.redeemScript;
/** The bytes that push a script of more than 255 bytes. */
const pushOf = (script: Uint8Array) => `4d${binToHex(Uint8Array.of(script.length & 0xff, script.length >> 8))}`;
/** Replaces the function argument at the start of the contract's input. */
const argument = (from: string, to: string) => (prepared: Prepared) => {
  const input = prepared.transaction.inputs[0];
  const unlocking = binToHex(input.unlockingBytecode);
  if (!unlocking.startsWith(from)) throw new Error('unexpected argument');
  prepared.transaction.inputs[0] = { ...input, unlockingBytecode: hexToBin(to + unlocking.slice(from.length)) };
};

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
    const poor = [coin(writer, sats(5_000))];
    const offer = { terms: call.terms, collateral: call.collateral, lots: 1, wallet: poor, prompt };
    expect(() => core('offerOption', offer)).toThrow(/does not hold enough BCH: \d+ sats are missing/);
    expect(() => core('faucet', { network: 'mainnet' })).toThrow('no test dollars on mainnet');
    expect(core('dollarTokens', { network: 'mainnet' })).toEqual([]);
  });
});
