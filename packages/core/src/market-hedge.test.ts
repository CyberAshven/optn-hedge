// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

/** The early auction of a hedge that the market settles (`contracts/market_hedge.cash`), on both sides of every limit. */

import { binToHex, hash256, hexToBin } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import type { Draft, OptionCoin, OptionTerms, OwnedCoin } from './core';
import { artifactOf, coreForTests, runInput, verify } from './testing';
import {
  address,
  behind,
  buyer as holder,
  category,
  coin,
  dollars,
  holding,
  locktime,
  OTHER_TOKEN,
  output,
  owned,
  paidTo,
  prepare,
  sats,
  sign,
  stranger as watch,
  tokens,
  twin,
  value,
  wallet,
  writer,
  type Prepared,
} from './testing-tx';

const core = await coreForTests();
const artifact = artifactOf('market_hedge');
const run = (prepared: Prepared, inputIndex = 0) => runInput(prepared, artifact, inputIndex);

const T0 = 1_800_000_000;
const DAY = 86_400;
const prompt = 'test';
/** The bit of a sequence number that says an age in time. Every step is 512 seconds. */
const IN_TIME = 0x40_0000;
const EARLY_STEPS = 64;
/** So long the share is everything. */
const HOLD_STEPS = 14;
const REST_STEPS = 42;
/** What the contract lets the miners have of a coin that goes back to rest. */
const MOST_FEE = 1_150n;
/** An age at which the share is a tenth of the coin, and that share of one BCH. */
const AGE = 42;
const SHARE = 10_011_292n;

/** One BCH for 600 dollars, or 594 in an auction that the watch key starts. */
const terms: OptionTerms = {
  writerPubkey: writer.publicKey,
  premiumSatoshis: '150000',
  offerEnd: T0 + DAY,
  expiry: T0 + 7 * DAY,
  strike: dollars(60_000),
  early: { tokens: '59400', watchPubkey: watch.publicKey },
};
const running = (amount: number): OptionTerms => ({ ...terms, early: { ...terms.early!, running: `${amount}` } });
const hedgeOf = (state = terms, satoshis = 100_000_000): OptionCoin => ({ terms: state, coin: coin(sats(satoshis)) });

const start = (amount = 59_400, signer = watch, option = hedgeOf()) =>
  core('startAuction', {
    option,
    holder: holder.publicKey,
    tokens: `${amount}`,
    signer: signer.publicKey,
    wallet: [owned(signer, sats(100_000))],
    prompt,
  });
const resume = (option = hedgeOf(running(59_400))) => core('resumeOption', { option, holder: holder.publicKey });
const settle = (age: number, payout?: string, option = hedgeOf(running(59_400)), by: OwnedCoin[] = wallet(watch)) =>
  core('settleOption', {
    terms: option.terms,
    holder: holder.publicKey,
    coin: option.coin,
    payout: payout ?? core('holderShare', { terms: option.terms, collateral: option.coin, age }).satoshis,
    age,
    wallet: by,
    keeper: watch.publicKey,
    prompt,
  });

const sequence = (sequenceNumber: number) => (prepared: Prepared) => {
  const [first, ...rest] = prepared.transaction.inputs;
  prepared.transaction = { ...prepared.transaction, inputs: [{ ...first, sequenceNumber }, ...rest] };
};
const version = (number: number) => (prepared: Prepared) => {
  prepared.transaction = { ...prepared.transaction, version: number };
};
/** Changes a part of the contract's input, before somebody signs it. */
const inUnlocking = (from: string, to: string) => (prepared: Prepared) => {
  const change = (unlocking: Uint8Array) => {
    const hex = binToHex(unlocking);
    expect(hex.split(from).length).toBeGreaterThan(1);
    return hexToBin(hex.replace(from, to));
  };
  const [first, ...inputs] = prepared.transaction.inputs;
  const [source, ...sources] = prepared.sourceOutputs;
  prepared.transaction.inputs = [{ ...first, unlockingBytecode: change(first.unlockingBytecode) }, ...inputs];
  prepared.sourceOutputs = [{ ...source, unlockingBytecode: change(source.unlockingBytecode) }, ...sources];
};
/** The same input for a coin in another state. `holder` empty is an offer, and `early` the strike of an auction. */
const inState = (state: { holder?: string; early?: number }) => (prepared: Prepared) => {
  const [source, ...sources] = prepared.sourceOutputs;
  const before = binToHex(source.contract?.redeemScript ?? scriptOf(source.unlockingBytecode));
  const amount = new Uint8Array(8);
  new DataView(amount.buffer).setBigInt64(0, BigInt(state.early ?? 0), true);
  const owner = state.holder === undefined ? `21${holder.publicKey}` : state.holder;
  const script = hexToBin(`${owner}08${binToHex(amount)}${before.slice(2 * (34 + 9))}`);
  const push = (bytes: Uint8Array) =>
    `4d${binToHex(Uint8Array.of(bytes.length & 0xff, bytes.length >> 8))}${binToHex(bytes)}`;
  inUnlocking(push(hexToBin(before)), push(script))(prepared);
  const lockingBytecode = Uint8Array.of(0xaa, 0x20, ...hash256(script), 0x87);
  const changed = prepared.sourceOutputs[0];
  const contract = source.contract && { redeemScript: script };
  prepared.sourceOutputs = [{ ...changed, lockingBytecode, ...(contract && { contract }) }, ...sources];
};
/** The redeem script at the end of an input, behind a push with two bytes of length. */
const scriptOf = (unlocking: Uint8Array) => {
  for (let at = 0; at < unlocking.length; at += 1) {
    const length = unlocking[at + 1] + 256 * unlocking[at + 2];
    if (unlocking[at] === 0x4d && at + 3 + length === unlocking.length) return unlocking.slice(at + 3);
  }
  throw new Error('no script');
};

/** What holds whenever the coin moves into the same script. `spare` satoshis of it can go to the miners. */
const checkMove = (draft: Draft, spare: bigint) => {
  const changed = (change: (prepared: Prepared) => void) => run(sign(draft, change));
  expect(changed(value(0, -spare))).toBe('ok');
  expect(changed(value(0, -spare - 1n))).toBe('collateral value');
  expect(changed(address(0))).toBe('hedge script');
  expect(changed(category(0, 5n))).toBe('collateral category');
};

describe('the start of an early auction', () => {
  it('moves all of the coin into the same script, and whoever starts it pays the miners', () => {
    for (const [amount, signer] of [
      [59_400, watch],
      [59_400, writer],
      [1, writer],
    ] as const) {
      const draft = start(amount, signer);
      expect(draft.signers).toEqual([
        [0, signer.publicKey],
        [1, signer.publicKey],
      ]);
      const started = sign(draft);
      expect(verify(started)).toBe(true);
      expect(started.transaction.outputs[0].valueSatoshis).toBe(100_000_000n);
      expect(paidTo(started, signer).satoshis).toBe(100_000n - BigInt(draft.minerFee));
      checkMove(draft, 0n);
      expect(run(sign(draft, value(0, 1n)))).toBe('collateral value');
    }
  });

  it('is for the writer at any strike and for the watch key at one', () => {
    expect(run(sign(start(), undefined, writer))).toBe('signature');
    expect(run(sign(start(59_400, writer), undefined, watch))).toBe('signature');
    // Somebody else names their own key and signs with it.
    const other = (from: typeof writer, to: typeof writer) => inUnlocking(`21${from.publicKey}`, `21${to.publicKey}`);
    expect(run(sign(start(), other(watch, holder), holder))).toBe('another key');
    expect(run(sign(start(59_399, writer), other(writer, watch), watch))).toBe('the watch key names the early strike');
    expect(() => start(59_399, watch)).toThrow('Only the writer starts an early auction');
    expect(() => start(59_401, writer)).toThrow('Strike of the auction');
    // 59,400 as the script has it, and one more, none and less than none.
    const strike = (to: string) => run(sign(start(59_400, writer), inUnlocking('0308e800', to)));
    expect(strike('0308e800')).toBe('ok');
    expect(strike('0309e800')).toBe('strike above the early one');
    expect(strike('00')).toBe('no strike');
    expect(strike('4f')).toBe('no strike');
    // Another strike than the one in the script that the coin moves into.
    expect(strike('0307e800')).toBe('hedge script');
  });

  it('takes no empty key where nobody watches', () => {
    const { watchPubkey: _watchPubkey, ...early } = terms.early!;
    const unwatched = hedgeOf({ ...terms, early });
    expect(verify(sign(start(59_400, writer, unwatched)))).toBe(true);
    const nobody = (prepared: Prepared) => {
      inUnlocking(`41${'00'.repeat(65)}21${writer.publicKey}`, '0000')(prepared);
    };
    const prepared = prepare(start(59_400, writer, unwatched));
    nobody(prepared);
    expect(run(prepared)).not.toBe('ok');
  });

  it('waits until the coin has rested for 42 steps', () => {
    const at = (number: number) => run(sign(start(), sequence(number)));
    expect(at(IN_TIME + REST_STEPS)).toBe('ok');
    expect(at(IN_TIME + REST_STEPS + 1)).toBe('ok');
    const early = 'the coin has to rest first';
    expect(at(IN_TIME + REST_STEPS - 1)).toBe(early);
    // Blocks are no time, and these numbers ask the network for nothing.
    expect(at(REST_STEPS)).toBe(early);
    expect(at(0xffff_ffff)).toBe(early);
    expect(at(0x8000_0000 + IN_TIME + REST_STEPS)).toBe(early);
    expect(run(sign(start(), version(1)))).toBe(early);
  });

  it('is for a coin that somebody bought and that is at rest', () => {
    expect(run(sign(start(), inState({ holder: '00' })))).toBe('not bought');
    expect(run(sign(start(), inState({ early: 1 })))).toBe('an auction is on');
    expect(run(sign(start(), inState({})))).toBe('ok');
  });
});

describe('an early auction', () => {
  it('is settled by anybody, for a share that falls with the age of the coin', () => {
    for (const [age, share] of [
      [0, 100_000_000n],
      [HOLD_STEPS, 100_000_000n],
      [HOLD_STEPS + 1, 93_076_416n],
      [AGE, SHARE],
      [EARLY_STEPS - 1, 1_002_260n],
    ] as const) {
      const draft = settle(age);
      expect(draft.signers.every(([, publicKey]) => publicKey === watch.publicKey)).toBe(true);
      const settled = sign(draft);
      expect(settled.transaction.inputs[0].sequenceNumber).toBe(IN_TIME + age);
      expect(settled.transaction.locktime).toBe(0);
      expect(verify(settled)).toBe(true);
      expect(paidTo(settled, writer)).toEqual({ satoshis: 1_000n, tokens: 59_400n });
      expect(paidTo(settled, holder)).toEqual({ satoshis: share, tokens: 0n });
    }
    expect(verify(sign(settle(AGE, '100000000')))).toBe(true);
  });

  it('leaves everything to the holder for two hours, and a little less in every step after that', () => {
    for (let age = 0; age < EARLY_STEPS; age += 1) {
      const settled = sign(settle(age));
      expect([age, run(settled)]).toEqual([age, 'ok']);
      // The contract rounds as the core does, in every step.
      expect([age, run(sign(settle(age), value(1, -1n)))]).toEqual([age, 'share value']);
      const share = Number(paidTo(settled, holder).satoshis);
      const left = Math.min(1, (126 - age) / 112);
      expect(share).toBe(Math.ceil(1e8 * left ** 8));
    }
  });

  it('is only settled for the whole early strike and the share of that age', () => {
    const changed = (change: (prepared: Prepared) => void) => run(sign(settle(AGE), change));
    expect(changed(value(1, 1n))).toBe('ok');
    expect(changed(value(1, -1n))).toBe('share value');
    expect(changed(address(1, writer))).toBe('share address');
    expect(changed(category(1, 5n))).toBe('share category');
    expect(changed(tokens(0, 1n))).toBe('ok');
    expect(changed(tokens(0, -1n))).toBe('strike tokens');
    expect(changed(value(0, -1n))).toBe('strike value');
    expect(changed(category(0))).toBe('strike category');
    expect(changed(address(0, watch))).toBe('strike address');
  });

  it('goes by the age that the network checks', () => {
    const everything = (number: number) => run(sign(settle(0), sequence(number)));
    expect(everything(IN_TIME)).toBe('ok');
    expect(everything(IN_TIME + EARLY_STEPS - 1)).toBe('ok');
    expect(everything(IN_TIME + EARLY_STEPS)).toBe('the auction is over');
    // Far enough out the eighth power would be as large as at the start.
    expect(everything(IN_TIME + 2 * (HOLD_STEPS + 112))).toBe('the auction is over');
    // An age in blocks, and one with the bit that turns the check off.
    expect(everything(IN_TIME - 1)).toBe('age in time');
    expect(everything(0)).toBe('age in time');
    expect(everything(0x8000_0000 + IN_TIME)).toBe('the auction is over');
    expect(everything(0xffff_ffff)).toBe('the auction is over');
    // Whoever claims less than there is gives the holder more, and nobody can claim more.
    expect(run(sign(settle(AGE), sequence(IN_TIME + AGE - 1)))).toBe('share value');
    expect(run(sign(settle(AGE), version(1)))).toBe('transaction version');
  });

  it('is only settled while one is on', () => {
    expect(run(sign(settle(0), inState({})))).toBe('no auction is on');
    expect(run(sign(settle(0), inState({ holder: '00', early: 59_400 })))).toBe('not bought');
    // Each auction has its own strike.
    expect(run(sign(settle(0), inState({ early: 59_401 })))).toBe('strike tokens');
    expect(run(sign(settle(0), inState({ early: 59_399 })))).toBe('ok');
  });

  it('leaves the holder the right to use it, for what the writer gets at that moment', () => {
    const exercise = (state: OptionTerms) =>
      core('exerciseOptions', { options: [hedgeOf(state)], holder: holder.publicKey, wallet: wallet(holder), prompt });
    for (const [state, due] of [
      [running(50_000), 50_000n],
      [terms, 60_000n],
    ] as const) {
      const used = sign(exercise(state));
      expect(verify(used)).toBe(true);
      expect(paidTo(used, writer).tokens).toBe(due);
      expect(run(sign(exercise(state), tokens(0, -1n)))).toBe('strike tokens');
      expect(run(sign(exercise(state), undefined, watch))).toBe('holder signature');
    }
  });

  it('does not change what happens after the end', () => {
    const atEnd = (state: OptionTerms, seconds: number) =>
      core('settleOption', {
        terms: state,
        holder: holder.publicKey,
        coin: coin(sats(100_000_000)),
        payout: '100000000',
        time: terms.expiry + seconds,
        wallet: wallet(watch),
        keeper: watch.publicKey,
        prompt,
      });
    for (const state of [terms, running(50_000)]) {
      const settled = sign(atEnd(state, 0));
      expect(verify(settled)).toBe(true);
      expect(paidTo(settled, writer).tokens).toBe(60_000n);
      expect(run(sign(atEnd(state, 0), tokens(0, -1n)))).toBe('strike tokens');
      expect(run(sign(atEnd(state, 0), locktime(terms.expiry - 1)))).toBe('not over yet');
      const home = core('reclaimOption', { terms: state, holder: holder.publicKey, coin: coin(sats(100_000_000)) });
      expect(verify(sign(home))).toBe(true);
      expect(run(sign(home, locktime(terms.expiry + 43_199)))).toBe('not over yet');
    }
  });

  it('pays its strike out of the coin itself', () => {
    const makerPubkey = writer.publicKey;
    const order = {
      terms: {
        makerPubkey,
        side: 'buy' as const,
        category: dollars(1).token!.category,
        price: '66000',
        minSatoshis: '1000000',
        end: T0 + 30 * DAY,
      },
      coin: coin(dollars(200_000, 2_000)),
    };
    const through = (age: number) =>
      core('settleThrough', {
        option: hedgeOf(running(59_400)),
        holder: holder.publicKey,
        liquidity: { orders: [order] },
        marginBps: 10,
        age,
        wallet: [owned(watch, sats(20_000))],
        keeper: watch.publicKey,
        prompt,
      });
    // The strike takes 0.9 BCH, so the share has to come down to a tenth of the coin.
    expect(() => through(AGE)).toThrow('It does not pay yet');
    const settled = sign(through(AGE + 1));
    expect(verify(settled)).toBe(true);
    expect(paidTo(settled, holder).satoshis).toBeGreaterThan(9_800_000n);
    // The share would have been less, and the holder gets all that is left.
    expect(SHARE).toBeGreaterThan(paidTo(settled, holder).satoshis);
  });
});

describe('an early auction that nobody took part in', () => {
  it('goes back to rest after 64 steps, by anybody, and pays the miners itself', () => {
    const draft = resume();
    expect(draft.signers).toEqual([]);
    const resting = sign(draft);
    expect(verify(resting)).toBe(true);
    expect(resting.transaction.inputs.length).toBe(1);
    expect(resting.transaction.outputs.length).toBe(1);
    const spare = MOST_FEE - BigInt(draft.minerFee);
    expect(spare).toBeGreaterThan(50n);
    checkMove(draft, spare);
    expect(run(sign(draft, value(0, 1n)))).toBe('ok');
    const at = (number: number) => run(sign(resume(), sequence(number)));
    expect(at(IN_TIME + EARLY_STEPS)).toBe('ok');
    expect(at(IN_TIME + EARLY_STEPS + 1)).toBe('ok');
    const open = 'the auction is still open';
    expect(at(IN_TIME + EARLY_STEPS - 1)).toBe(open);
    expect(at(EARLY_STEPS)).toBe(open);
    expect(at(0xffff_ffff)).toBe(open);
    expect(run(sign(resume(), version(1)))).toBe(open);
    expect(run(sign(resume(), inState({})))).toBe('no auction is on');
  });
});

describe('a hedge that holds tokens as well', () => {
  /** Tokens in the coin of the contract, and how many of them are in the output that it goes to. */
  const holdsTokens = (held: bigint, index: number, left: bigint) => (prepared: Prepared) => {
    const token = (amount: bigint) => ({ category: hexToBin(OTHER_TOKEN), amount });
    const [source, ...sources] = prepared.sourceOutputs;
    prepared.sourceOutputs = [{ ...source, token: token(held) }, ...sources];
    output(index, (changed) => {
      changed.token = token(left);
    })(prepared);
  };

  it('moves all of them, and none that it does not have', () => {
    const offers = [hedgeOf()];
    const home = { terms, holder: holder.publicKey, coin: hedgeOf().coin };
    for (const [draft, reason] of [
      [core('takeOptions', { offers, wallet: wallet(holder), prompt }), 'collateral tokens'],
      [start(), 'collateral tokens'],
      [resume(), 'collateral tokens'],
      [core('reclaimOption', home), 'return tokens'],
    ] as const) {
      for (const [left, expected] of [
        [1_000_000n, 'ok'],
        [999_999n, reason],
        [1_000_001n, reason],
      ] as const) {
        expect(run(sign(draft, holdsTokens(1_000_000n, 0, left)))).toBe(expected);
      }
    }
  });

  it('gives the holder the same share of them', () => {
    // A tenth and a bit, rounded up.
    for (const [left, expected] of [
      [100_113n, 'ok'],
      [100_112n, 'share tokens'],
    ] as const) {
      expect(run(sign(settle(AGE), holdsTokens(1_000_000n, 1, left)))).toBe(expected);
    }
  });
});

describe('two hedges in one transaction', () => {
  /** The second one gets the same outputs as the first, with a satoshi less in the first of them. */
  const pair = (draft: Draft, less: bigint) =>
    sign(draft, (prepared) => {
      twin(prepared);
      const [strike, share, ...rest] = prepared.transaction.outputs;
      const second = { ...strike, valueSatoshis: strike.valueSatoshis - less };
      prepared.transaction = { ...prepared.transaction, outputs: [strike, share, second, share, ...rest] };
      return draft.signers.filter(([index]) => index === 0).map(([, publicKey]) => [1, publicKey]);
    });

  it('each get their own strike', () => {
    const option = hedgeOf();
    const use = { options: [option], holder: holder.publicKey, wallet: wallet(holder), prompt };
    for (const draft of [settle(AGE), core('exerciseOptions', use)]) {
      expect([0, 1].map((input) => run(pair(draft, 0n), input))).toEqual(['ok', 'ok']);
      expect([0, 1].map((input) => run(pair(draft, 1n), input))).toEqual(['ok', 'strike value']);
    }
  });

  it('each pay the fee of their own offer', () => {
    const fee = { satoshis: '15000', scriptHash: 'ab'.repeat(32) };
    const first = hedgeOf({ ...terms, fee });
    const offers = [first, { ...first, coin: coin(sats(100_000_000)) }];
    const draft = core('takeOptions', { offers, wallet: wallet(holder), prompt });
    const last = prepare(draft).transaction.outputs.length - 1;
    const both = (change?: (prepared: Prepared) => void) => [0, 1].map((input) => run(sign(draft, change), input));
    expect(both()).toEqual(['ok', 'ok']);
    expect(both(value(last, -1n))).toEqual(['fee value', 'ok']);
    expect(both(value(last - 1, -1n))).toEqual(['ok', 'fee value']);
  });
});

describe('a hedge with a way out', () => {
  it('goes through all of its states', () => {
    const offered = sign(
      core('offerOption', { terms, collateral: sats(100_000_000), lots: 1, wallet: wallet(writer), prompt }),
    );
    expect(verify(offered)).toBe(true);
    const offers = [{ terms, coin: holding(offered, 0) }];
    const taken = sign(core('takeOptions', { offers, wallet: wallet(holder), prompt }));
    expect(verify(taken)).toBe(true);
    let held = { terms, coin: holding(taken, 0) };
    for (const amount of [59_400, 30_000]) {
      const started = sign(start(amount, writer, held));
      expect(verify(started)).toBe(true);
      held = { terms: running(amount), coin: holding(started, 0) };
      if (amount === 30_000) break;
      const resting = sign(resume(held));
      expect(verify(resting)).toBe(true);
      held = { terms, coin: holding(resting, 0) };
    }
    const settled = sign(settle(AGE, undefined, held));
    expect(verify(settled)).toBe(true);
    expect(paidTo(settled, writer).tokens).toBe(30_000n);
    // Only the way back to rest was paid out of the coin.
    const gone = 100_000_000n - BigInt(held.coin.satoshis);
    expect(gone).toBeGreaterThan(1_000n);
    expect(gone).toBeLessThanOrEqual(MOST_FEE);
  });

  it('is paid for in the outputs of its own place', () => {
    for (const [does, draft, reason] of [
      ['start', start(), 'hedge script'],
      ['resume', resume(), 'hedge script'],
      ['settle', settle(AGE), 'strike address'],
    ] as const) {
      expect([does, run(sign(draft, behind(true)), 1)]).toEqual([does, 'ok']);
      expect(run(sign(draft, behind(false)), 1)).not.toBe('ok');
      const both = sign(draft, (prepared) => {
        twin(prepared);
        return does === 'start' ? [[1, watch.publicKey]] : [];
      });
      expect([does, run(both)]).toEqual([does, 'ok']);
      // With one output only there is nothing in the place of the second coin.
      expect(run(both, 1)).toMatch(does === 'settle' ? reason : 'invalid transaction output index');
    }
  });
});
