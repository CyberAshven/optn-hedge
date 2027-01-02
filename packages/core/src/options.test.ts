// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

import { binToHex, hash256, hexToBin, lockingBytecodeToCashAddress, type Output } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import type { Assets, Draft, Holding, OptionCoin, OptionTerms } from './core';
import { artifactOf, coreForTests, runInput, verify } from './testing';
import {
  address,
  argument,
  behind,
  buyer,
  category,
  coin,
  DOLLAR,
  dollars,
  finalSequence,
  holding,
  locktime,
  noTokens,
  owned,
  paidTo,
  prepare,
  sats,
  sign,
  stranger,
  tokens,
  twin,
  value,
  wallet,
  writer,
  type Prepared,
  type Unsigned,
} from './testing-tx';

const core = await coreForTests();
const optionArtifact = artifactOf('option');
const hedgeArtifact = artifactOf('market_hedge');
const faucetArtifact = artifactOf('faucet');

const run = (prepared: Prepared, artifact = optionArtifact, inputIndex = 0) => runInput(prepared, artifact, inputIndex);

const T0 = 1_800_000_000;
const DAY = 86_400;
/** How long after its end an option can be settled. */
const WINDOW = 43_200;
const callTerms: OptionTerms = {
  writerPubkey: writer.publicKey,
  premiumSatoshis: '150000',
  offerEnd: T0 + DAY,
  expiry: T0 + 7 * DAY,
  strike: dollars(60_000),
};
/** Both kinds: the buyer may buy 1 BCH for $600, or sell 1 BCH for $400. The hedge is a call in a contract of its own,
 * which does the same as long as nobody starts an early auction. `mostFee` is what it lets the miners have. */
const option = { artifact: optionArtifact, mostFee: 1_000n };
const kinds = [
  { ...option, name: 'call', terms: callTerms, collateral: sats(100_000_000) },
  { ...option, name: 'put', terms: { ...callTerms, strike: sats(100_000_000) }, collateral: dollars(40_000, 2_000) },
  {
    artifact: hedgeArtifact,
    mostFee: 1_150n,
    name: 'hedge',
    terms: { ...callTerms, early: { tokens: '59400', watchPubkey: stranger.publicKey } },
    collateral: sats(100_000_000),
  },
];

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
  const { terms, collateral, name, artifact, mostFee } = kind;
  const isCall = name !== 'put';
  const run = (prepared: Prepared, inputIndex = 0) => runInput(prepared, artifact, inputIndex);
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
      expect([does, run(sign(draft, behind(true)), 1)]).toEqual([does, 'ok']);
      expect(run(sign(draft, behind(false)), 1)).toContain(reason);
      // An equal option next to it needs a payment of its own.
      const both = sign(draft, (prepared) => {
        twin(prepared);
        return does === 'exercise' ? [[1, buyer.publicKey]] : [];
      });
      expect([does, run(both)]).toEqual([does, 'ok']);
      expect(run(both, 1)).toContain(reason);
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
      const spare = mostFee - BigInt(reclaim.minerFee);
      expect(spare).toBeGreaterThan(100n);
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

describe('the fee that an offer names', () => {
  const [call, put] = kinds;
  const scriptHash = 'ab'.repeat(32);
  const offerOf = ({ terms, collateral }: (typeof kinds)[number], satoshis?: number): OptionCoin => ({
    terms: satoshis === undefined ? terms : { ...terms, fee: { satoshis: `${satoshis}`, scriptHash } },
    coin: coin(collateral),
  });
  const feesIn = ({ transaction: { outputs } }: Prepared) =>
    outputs.filter((output) => binToHex(output.lockingBytecode) === `aa20${scriptHash}87`).map((output) => output.valueSatoshis);
  /** Changes the outputs as a whole. */
  const outputs = (edit: (outputs: Output[]) => Output[]) => (prepared: Prepared) => {
    prepared.transaction = { ...prepared.transaction, outputs: edit(prepared.transaction.outputs) };
  };

  it.each(kinds)('is paid by whoever buys the $name', (kind) => {
    const take = takeOf(offerOf(kind, 15_000));
    const bought = sign(take);
    expect(verify(bought)).toBe(true);
    expect(feesIn(bought)).toEqual([15_000n]);
    expect(paidTo(bought, writer).satoshis).toBe(150_000n);
    const last = bought.transaction.outputs.length - 1;
    const changed = (change: (prepared: Prepared) => void) => run(sign(take, change), kind.artifact);
    expect(changed(value(last, 1n))).toBe('ok');
    expect(changed(value(last, -1n))).toBe('fee value');
    expect(changed(address(last))).toBe('fee address');
    expect(changed(category(last, 5n))).toBe('fee carries a token');
    // Left out, or in another place.
    expect(changed(outputs((all) => all.slice(0, -1)))).toBe('fee address');
    expect(changed(outputs((all) => [...all.slice(0, -2), all[last], all[last - 1]]))).toBe('fee address');
  });

  it('is paid once for each offer', () => {
    const take = takeOf(offerOf(put), offerOf(call, 15_000), offerOf(put, 1_000));
    const bought = sign(take);
    expect(verify(bought)).toBe(true);
    expect(feesIn(bought)).toEqual([1_000n, 15_000n]);
    const last = bought.transaction.outputs.length - 1;
    const runAll = (change: (prepared: Prepared) => void) => {
      const prepared = sign(take, change);
      return [0, 1, 2].map((index) => run(prepared, optionArtifact, index));
    };
    expect(runAll(value(last, -1n))).toEqual(['fee value', 'ok', 'ok']);
    expect(runAll(value(last - 1, -1n))).toEqual(['ok', 'fee value', 'ok']);
    // The larger one does not count for both.
    expect(runAll(outputs((all) => all.filter((_, index) => index !== last - 1)))).toEqual(['ok', 'fee address', 'ok']);
  });

  it('is a tenth of the premium at most, and a page signs no more than that', () => {
    const { terms, collateral } = call;
    const most = (premiumSatoshis: string) =>
      core('optionFee', { terms: { ...terms, premiumSatoshis }, collateral, now: T0 });
    expect(most('150000')).toBe('15000');
    expect(most('10000')).toBe('1000');
    expect(most('9999')).toBe('0');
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
    const real = core('dollarTokens', { network: 'mainnet' }).map(({ symbol, decimals }) => [symbol, decimals]);
    expect(real).toEqual([['PUSD', 2], ['MUSD', 6]]);
  });
});
