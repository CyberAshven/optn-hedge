// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

import { binToHex, hexToBin, type Output } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import type { Assets, SpotOrder, SpotTerms } from './core';
import { artifactOf, coreForTests, runInput, verify } from './testing';
import {
  address,
  behind,
  buyer as taker,
  category,
  coin,
  DOLLAR,
  dollars,
  finalSequence,
  holding,
  locktime,
  noTokens,
  OTHER_TOKEN,
  paidTo,
  prepare,
  sats,
  sign,
  stranger,
  tokens,
  twin,
  value,
  wallet,
  writer as maker,
  type Prepared,
} from './testing-tx';

const core = await coreForTests();
const artifact = artifactOf('spot_order');
const run = (prepared: Prepared, inputIndex = 0) => runInput(prepared, artifact, inputIndex);

const END = 1_800_000_000;
const BCH = 100_000_000;
const LEAST = 1_000_000;
const RESERVE = 2_000;
const scriptHash = 'ab'.repeat(32);
const prompt = 'test';

/** 200 dollars for one BCH, so a cent is 5,000 satoshis and every amount below comes out even. */
const sellTerms: SpotTerms = {
  makerPubkey: maker.publicKey,
  side: 'sell',
  category: DOLLAR,
  price: '20000',
  minSatoshis: `${LEAST}`,
  end: END,
  fee: { rate: 1_000, scriptHash },
};
const kinds = [
  { name: 'sells', terms: sellTerms, whole: sats(BCH + RESERVE) },
  { name: 'buys', terms: { ...sellTerms, side: 'buy' as const }, whole: dollars(20_000, RESERVE) },
];

const fillOf = (...fills: Array<[SpotOrder, number]>) =>
  core('fillSpot', {
    fills: fills.map(([order, satoshis]) => ({ order, satoshis: `${satoshis}` })),
    taker: taker.publicKey,
    wallet: wallet(taker),
    prompt,
  });
const homeOf = (order: SpotOrder) => core('spotHome', { order });
const outputs = (edit: (outputs: Output[]) => Output[]) => (prepared: Prepared) => {
  prepared.transaction = { ...prepared.transaction, outputs: edit(prepared.transaction.outputs) };
};
/** Puts so many dollars into an output that holds none. */
const token = (index: number, amount: bigint) => (prepared: Prepared) => {
  const { outputs: all } = prepared.transaction;
  const edit = (output: Output, at: number) =>
    at === index ? { ...output, token: { category: hexToBin(DOLLAR), amount } } : output;
  prepared.transaction = { ...prepared.transaction, outputs: all.map(edit) };
};
const both = (...changes: Array<(prepared: Prepared) => void>) => (prepared: Prepared) =>
  changes.forEach((change) => change(prepared));
/** Gives the order's own coin other contents, which it did not get from a draft. */
const held = (assets: Assets) => (prepared: Prepared) => {
  const [source, ...rest] = prepared.sourceOutputs;
  const token = assets.token && {
    amount: BigInt(assets.token.amount),
    category: hexToBin(assets.token.category),
  };
  prepared.sourceOutputs = [{ ...source, valueSatoshis: BigInt(assets.satoshis), token }, ...rest];
};

describe.each(kinds)('an order that $name BCH', ({ name, terms, whole }) => {
  const sells = name === 'sells';
  const order: SpotOrder = { terms, coin: coin(whole) };

  it('is put on offer, filled in parts and goes home', () => {
    const offered = sign(core('offerSpot', { terms, satoshis: `${BCH}`, wallet: wallet(maker), prompt }));
    expect(verify(offered)).toBe(true);
    const fresh = { terms, coin: holding(offered, 0) };
    expect(fresh.coin).toMatchObject(whole);

    const first = sign(fillOf([fresh, BCH / 4]));
    expect(verify(first)).toBe(true);
    const rest = { terms, coin: holding(first, 0) };
    expect(rest.coin).toMatchObject(
      sells ? dollars(5_000, (BCH * 3) / 4 + RESERVE) : dollars(15_000, BCH / 4 + RESERVE),
    );
    const had = sells ? 80_000n - 5_000n : 50_000n + 30_000n + 5_000n;
    const paid = paidTo(first, taker);
    // The dollars that were not needed stay where they are.
    expect([had, had - (sells ? 30_000n : 80_000n)]).toContain(paid.tokens);

    const second = sign(fillOf([rest, (BCH * 3) / 4]));
    expect(verify(second)).toBe(true);
    const filled = { terms, coin: holding(second, 0) };
    expect(filled.coin).toMatchObject(sells ? dollars(20_000, RESERVE) : sats(BCH + RESERVE));
    // Nobody has to wait for the end now, and nobody signs.
    const home = homeOf(filled);
    expect(home.signers).toEqual([]);
    expect(prepare(home).transaction.locktime).toBe(0);
    expect(verify(sign(home))).toBe(true);
    expect(paidTo(sign(home), maker).tokens).toBe(sells ? 20_000n : 0n);
  });

  it('is only filled at its price or a better one', () => {
    const fill = fillOf([order, BCH / 2]);
    const changed = (change: (prepared: Prepared) => void) => run(sign(fill, change));
    expect(changed(value(0, 0n))).toBe('ok');
    // One unit better for the maker, and one worse.
    expect(changed(tokens(0, 1n))).toBe('ok');
    expect(changed(tokens(0, -1n))).toBe('price');
    expect(changed(value(0, 1n))).toBe('ok');
    expect(changed(value(0, -1n))).toBe('price');
    expect(changed(address(0))).toBe('order script');
    expect(changed(category(0))).toBe('foreign token put in');
    expect(changed(noTokens(0))).toBe('price');
  });

  it('swaps nothing for nothing', () => {
    const idle = (prepared: Prepared) => {
      const [source] = prepared.sourceOutputs;
      const { valueSatoshis, token } = source;
      const [first, ...others] = prepared.transaction.outputs;
      const same = { lockingBytecode: first.lockingBytecode, valueSatoshis, ...(token && { token }) };
      prepared.transaction = { ...prepared.transaction, outputs: [same, ...others] };
    };
    const fill = fillOf([order, BCH / 2]);
    expect(run(sign(fill, idle))).toBe('nothing swapped');
    // The same for one that is filled already.
    const filled = sells ? dollars(20_000, RESERVE) : sats(BCH + RESERVE);
    expect(run(sign(fill, both(held(filled), idle)))).toBe('nothing swapped');
    // A present is no fill either.
    expect(run(sign(fill, both(idle, value(0, 1n))))).toBe(sells ? 'nothing swapped' : 'too small a part');
    expect(run(sign(fill, both(idle, value(0, -1n))))).toBe('price');
  });

  it('is filled in parts that are large enough, or completely', () => {
    const free = { ...terms, fee: undefined };
    const small = { terms: free, coin: coin(whole) };
    const fill = fillOf([small, LEAST]);
    const changed = (change: (prepared: Prepared) => void) => run(sign(fill, change));
    expect(changed(value(0, 0n))).toBe('ok');
    // 200 cents for 0.01 BCH. One satoshi less changes hands, and the cents still pay for it.
    expect(changed(sells ? value(0, 1n) : both(value(0, -1n), tokens(0, 1n)))).toBe('too small a part');
    expect(() => fillOf([small, LEAST - 5_000])).toThrow('is filled with 1000000 sats or more');

    // What is left after a large fill may be less than that.
    const crumbs = { terms: free, coin: coin(sells ? dollars(19_900, 500_000 + RESERVE) : dollars(100, BCH)) };
    const last = fillOf([crumbs, 500_000]);
    expect(verify(sign(last))).toBe(true);
    // All but one satoshi, or all but one cent.
    const allButOne = sells ? value(0, 1n) : token(0, 1n);
    expect(run(sign(last, allButOne))).toBe('too small a part');
  });

  it('keeps its reserve', () => {
    const fill = fillOf([{ terms: { ...terms, fee: undefined }, coin: coin(whole) }, BCH]);
    expect(run(sign(fill))).toBe('ok');
    const less = value(0, -1n);
    expect(run(sign(fill, both(less, ...(sells ? [tokens(0, 1_000n)] : []))))).toBe(sells ? 'reserve' : 'price');
  });

  it('takes no coin that holds another token', () => {
    const fill = fillOf([order, BCH / 2]);
    const foreign = { ...whole, token: { category: OTHER_TOKEN, amount: '20000' } };
    expect(run(sign(fill, held(foreign)))).toBe('foreign token in the order');
  });

  it('asks for the fee from 1,000 satoshis on, in the place of its own', () => {
    const fill = fillOf([order, BCH / 2]);
    const filled = sign(fill);
    const last = filled.transaction.outputs.length - 1;
    expect(binToHex(filled.transaction.outputs[last].lockingBytecode)).toBe(`aa20${scriptHash}87`);
    expect(filled.transaction.outputs[last].valueSatoshis).toBe(50_000n);
    const changed = (change: (prepared: Prepared) => void) => run(sign(fill, change));
    expect(changed(value(last, 1n))).toBe('ok');
    expect(changed(value(last, -1n))).toBe('fee value');
    expect(changed(address(last))).toBe('fee address');
    expect(changed(category(last, 5n))).toBe('fee carries a token');
    expect(changed(outputs((all) => all.slice(0, -1)))).toBe('fee address');

    // 0.01 BCH is the first swap with a fee.
    const least = sign(fillOf([order, LEAST]));
    expect(least.transaction.outputs.at(-1)!.valueSatoshis).toBe(1_000n);
    expect(run(least)).toBe('ok');
    const without = outputs((all) => all.slice(0, -1));
    expect(run(sign(fillOf([order, LEAST]), without))).toBe('fee address');
    const lower = { ...terms, minSatoshis: '900000' };
    const below = sign(fillOf([{ terms: lower, coin: coin(whole) }, LEAST - 5_000]));
    expect(run(below)).toBe('ok');
    expect(below.transaction.outputs.some((o) => binToHex(o.lockingBytecode) === `aa20${scriptHash}87`)).toBe(false);
  });

  it('is paid for in the output of its own place', () => {
    const fill = fillOf([order, BCH / 2]);
    const shifted = sign(fill, behind(true));
    // Two coins in front of it in the outputs, but only one in the inputs.
    expect(run(shifted, 1)).toBe('order script');
    const twins = sign(fill, twin);
    expect(run(twins)).toBe('ok');
    expect(run(twins, 1)).toBe('order script');
  });

  it('is taken back by its maker alone, at any time', () => {
    const cancel = core('cancelSpot', { orders: [order], prompt });
    expect(verify(sign(cancel))).toBe(true);
    expect(run(sign(cancel, undefined, stranger))).toBe('maker signature');
    expect(run(sign(cancel, undefined, taker))).toBe('maker signature');
    // The maker may do with it what they like.
    expect(run(sign(cancel, address(0)))).toBe('ok');
  });

  it('goes home after its end, and not before', () => {
    const home = homeOf(order);
    const changed = (change: (prepared: Prepared) => void) => run(sign(home, change));
    expect(prepare(home).transaction.locktime).toBe(END);
    expect(verify(sign(home))).toBe(true);
    expect(changed(locktime(END + 1))).toBe('ok');
    expect(changed(locktime(END - 1))).toBe('not over yet');
    expect(changed(locktime(499_999_999))).toBe('not over yet');
    expect(changed(finalSequence)).toBe('not over yet');
    expect(changed(address(0))).toBe('return address');
    const spare = 1_000n - BigInt(home.minerFee);
    expect(spare).toBeGreaterThan(300n);
    expect(changed(value(0, -spare))).toBe('ok');
    expect(changed(value(0, -spare - 1n))).toBe('return value');
    if (sells) {
      expect(changed(category(0, 5n))).toBe('return category');
    } else {
      expect(changed(tokens(0, -1n))).toBe('return tokens');
      expect(changed(noTokens(0))).toBe('return category');
    }
  });

  it('counts as filled when less is left than one fill may be', () => {
    const now = locktime(0);
    const open = (left: Assets) => {
      const home = homeOf({ terms, coin: coin(left) });
      return run(sign(home, now));
    };
    if (sells) {
      expect(open(dollars(19_800, LEAST + RESERVE - 1))).toBe('ok');
      expect(open(dollars(19_800, LEAST + RESERVE))).toBe('not over yet');
    } else {
      // 200 cents are worth 0.01 BCH.
      expect(open(dollars(199, BCH))).toBe('ok');
      expect(open(dollars(200, BCH))).toBe('not over yet');
    }
  });

  it('comes back with an NFT in it that somebody else has put there', () => {
    const filled = sells ? dollars(20_000, RESERVE) : sats(BCH + RESERVE);
    for (const left of [whole, filled]) {
      for (const nft of ['', '0badc0de']) {
        const one = { terms, coin: coin(left), nft };
        const home = sign(homeOf(one));
        expect(home.sourceOutputs[0].token?.nft).toEqual({ capability: 'none', commitment: hexToBin(nft) });
        expect(verify(home)).toBe(true);
        // Dollars show the category of the order as well, and a coin without an NFT is easier to spend.
        expect(home.transaction.outputs[0].token?.nft !== undefined).toBe(left.token === undefined);
        const cancel = sign(core('cancelSpot', { orders: [one], prompt }));
        expect(verify(cancel)).toBe(true);
        expect(cancel.transaction.outputs[0].token?.nft).toBeUndefined();
      }
    }
  });

  it('goes home as the first input only', () => {
    // Otherwise the address of the maker in a later output could be paid once for two contracts.
    expect(run(sign(homeOf(order), behind(true)), 1)).toBe('only as the first input');
    expect(run(sign(homeOf(order), behind(false)), 1)).toBe('only as the first input');
  });

  it('adds up for the largest amounts there are', () => {
    const most: Assets = sells
      ? sats(21e14)
      : { satoshis: `${RESERVE}`, token: { category: DOLLAR, amount: `${2n ** 63n - 1n}` } };
    const price = sells ? '1000000000000000' : '100000000000000';
    const huge = { terms: { ...terms, price, fee: undefined }, coin: coin(most) };
    const home = homeOf(huge);
    expect(run(sign(home))).toBe('ok');
    expect(run(sign(home, locktime(0)))).toBe('not over yet');
  });
});

describe('several orders in one transaction', () => {
  const [sell, buy] = kinds;
  const orderOf = ({ terms, whole }: (typeof kinds)[number], price: string): SpotOrder => ({
    terms: { ...terms, price },
    coin: coin(whole),
  });

  it('pay each other, and whoever brings them together keeps what lies between their prices', () => {
    const cheap = orderOf(sell, '19900');
    const dear = { ...orderOf(buy, '20100'), coin: coin(dollars(20_100, RESERVE)) };
    const matched = sign(fillOf([cheap, BCH], [dear, BCH]));
    expect(verify(matched)).toBe(true);
    expect([run(matched, 0), run(matched, 1)]).toEqual(['ok', 'ok']);
    expect(holding(matched, 0)).toMatchObject(dollars(19_900, RESERVE));
    expect(holding(matched, 1)).toMatchObject(sats(BCH + RESERVE));
    // The dollars of the buyer paid the seller, and 200 cents are left over.
    expect(paidTo(matched, taker).tokens).toBe(200n);
  });

  it('each need a payment and a fee of their own', () => {
    const fill = () => fillOf([orderOf(sell, '20000'), BCH / 2], [orderOf(sell, '20000'), BCH]);
    const filled = sign(fill());
    expect(verify(filled)).toBe(true);
    const last = filled.transaction.outputs.length - 1;
    const runBoth = (change: (prepared: Prepared) => void) => {
      const prepared = sign(fill(), change);
      return [run(prepared, 0), run(prepared, 1)];
    };
    expect(runBoth(tokens(0, -1n))).toEqual(['price', 'ok']);
    expect(runBoth(tokens(1, -1n))).toEqual(['ok', 'price']);
    expect(runBoth(value(last, -1n))).toEqual(['fee value', 'ok']);
    expect(runBoth(value(last - 1, -1n))).toEqual(['ok', 'fee value']);
    // One fee less: the one that is left does not count for both.
    expect(runBoth(outputs((all) => all.slice(0, -1)))).toContain('fee address');
  });

  it('are twenty at most, and that many still work', () => {
    const many = Array.from({ length: 21 }, () => orderOf(sell, '20000'));
    const some = many.slice(1).map((order): [SpotOrder, number] => [order, LEAST]);
    const filled = sign(fillOf(...some));
    expect(verify(filled)).toBe(true);
    expect(verify(sign(core('cancelSpot', { orders: many.slice(1), prompt })))).toBe(true);
    expect(() => fillOf(...some, [many[0], LEAST])).toThrow('One transaction is for 1 to 20 orders');
    expect(() => core('cancelSpot', { orders: many, prompt })).toThrow('One transaction is for 1 to 20 orders');
  });
});
