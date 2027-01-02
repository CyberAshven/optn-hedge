// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

/** Options, spot orders and pools in one transaction. Every script of it runs in the virtual machine. */

import { binToHex, encodeTransaction, hash160, hash256, hexToBin } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import type { Liquidity, OptionCoin, OptionTerms, Pool, SpotOrder, SpotPlan, SpotTerms } from './core';
import { coreForTests, verify } from './testing';
import {
  buyer as holder,
  coin,
  DOLLAR,
  dollars,
  output,
  owned,
  paidTo,
  sats,
  sign,
  stranger as keeper,
  tokens,
  value,
  writer,
  type Prepared,
} from './testing-tx';

const core = await coreForTests();

const END = 1_800_000_000;
const HOUR = 3_600;
const BCH = 100_000_000;
const PRICE = 20_000;
const scriptHash = 'ab'.repeat(32);
const prompt = 'test';

const order = (side: 'sell' | 'buy', price: number, bch: number): SpotOrder => {
  const terms: SpotTerms = {
    makerPubkey: writer.publicKey,
    side,
    category: DOLLAR,
    price: `${price}`,
    minSatoshis: '1000000',
    end: END + 30 * 24 * HOUR,
    fee: { rate: 1_000, scriptHash },
  };
  return { terms, coin: coin(side === 'sell' ? sats(bch * BCH + 2_000) : dollars(Math.round(bch * price), 2_000)) };
};
const pool = (bch: number, price: number): Pool => ({
  ownerHash: binToHex(hash160(writer.pub)),
  coin: coin(dollars(bch * price, bch * BCH)),
});

/** The script of a pool as the owner's wallet writes it, apart from our core. */
const poolScript = (ownerHash: string) => {
  const redeem = hexToBin(
    `746376a914${ownerHash}88ac67c0d1c0ce88c25288c0cdc0c788c0c6c0d095c0c6c0cc9490539502e80396c0cc7c94c0d3957ca268`,
  );
  return { redeem, locking: `aa20${binToHex(hash256(redeem))}87` };
};

/** The right to buy one BCH for 180 dollars or to sell it for 220, while it costs about 200. */
const option = (kind: 'call' | 'put'): OptionCoin => {
  const terms: OptionTerms = {
    writerPubkey: writer.publicKey,
    premiumSatoshis: '150000',
    offerEnd: END - 24 * HOUR,
    expiry: END,
    strike: kind === 'call' ? dollars(18_000) : sats(BCH),
  };
  return { terms, coin: coin(kind === 'call' ? sats(BCH) : dollars(22_000, 1_500)) };
};
const liquidity = (): Liquidity => ({
  orders: [order('buy', PRICE, 0.3), order('buy', PRICE - 10, 0.2), order('sell', PRICE + 100, 0.5)],
  pools: [pool(100, PRICE), pool(50, PRICE)],
});
const small = (satoshis = 20_000) => [owned(keeper, sats(satoshis))];

const settle = (kind: 'call' | 'put', found = liquidity()) =>
  sign(
    core('settleThrough', {
      option: option(kind),
      holder: holder.publicKey,
      liquidity: found,
      marginBps: 10,
      time: END + 10 * HOUR,
      wallet: small(),
      keeper: keeper.publicKey,
      prompt,
    }),
  );
/** Where the transaction spends and pays orders and pools. */
const places = ({ sourceOutputs, transaction }: Prepared) => {
  const isPool = (index: number) =>
    binToHex(sourceOutputs[index].lockingBytecode) === poolScript(binToHex(hash160(writer.pub))).locking;
  const isOrder = (index: number) => sourceOutputs[index].contract?.redeemScript !== undefined && !isPool(index);
  const all = transaction.inputs.map((_, index) => index);
  return { pools: all.filter(isPool), contracts: all.filter(isOrder) };
};

describe.each(['call', 'put'] as const)('a %s that pays its own strike', (kind) => {
  it('is settled with orders and pools by somebody with one small coin', () => {
    const settled = settle(kind);
    expect(verify(settled)).toBe(true);
    const strike = paidTo(settled, writer);
    expect(strike).toEqual(
      kind === 'call' ? { satoshis: 1_000n, tokens: 18_000n } : { satoshis: BigInt(BCH), tokens: 0n },
    );
    const share = paidTo(settled, holder);
    const back = paidTo(settled, keeper);
    if (kind === 'call') {
      expect(share.satoshis).toBeGreaterThan(9_500_000n);
      expect(back.satoshis).toBeGreaterThan(20_000n + 80_000n);
    } else {
      expect(share.tokens).toBeGreaterThan(1_700n);
      expect(back.tokens).toBeGreaterThanOrEqual(20n);
      expect(back.satoshis).toBeGreaterThanOrEqual(20_000n);
    }
    const { pools } = places(settled);
    expect(pools.length).toBeGreaterThan(0);
    expect(Math.min(...pools)).toBeGreaterThanOrEqual(2);
  });

  it('is used by its holder, who needs no coin for it', () => {
    const draft = core('exerciseThrough', {
      option: option(kind),
      holder: holder.publicKey,
      liquidity: liquidity(),
      wallet: [],
      prompt,
    });
    expect(draft.signers).toEqual([[0, holder.publicKey]]);
    const used = sign(draft);
    expect(verify(used)).toBe(true);
    const got = paidTo(used, holder);
    expect(draft.gain).toEqual({ satoshis: `${got.satoshis}`, tokens: `${got.tokens}` });
    if (kind === 'call') expect(got.satoshis).toBeGreaterThan(9_700_000n);
    else expect(got.tokens).toBeGreaterThan(1_750n);
  });

  it('goes through orders alone and through a pool alone', () => {
    const side = kind === 'call' ? 'buy' : 'sell';
    expect(verify(settle(kind, { orders: [order(side, PRICE, 2)] }))).toBe(true);
    expect(verify(settle(kind, { pools: [pool(200, PRICE)] }))).toBe(true);
  });

  it('gives nobody more than the scripts allow', () => {
    const settled = () => settle(kind);
    const { transaction } = settled();
    const { pools, contracts } = places(settled());
    const change = (edit: (prepared: Prepared) => void) => {
      const prepared = settled();
      edit(prepared);
      // The keeper's own input signs the whole transaction, so it is signed anew.
      return verify(sign({ ...prepared, signers: [[1, keeper.publicKey]] }));
    };
    const last = transaction.outputs.length - 1;
    expect(change(() => undefined)).toBe(true);
    for (const index of pools) {
      // One satoshi or one cent less in the pool than its product asks for.
      expect(change(value(index, -40_000n))).not.toBe(true);
      expect(change(tokens(index, -3n))).not.toBe(true);
    }
    for (const index of contracts.filter((each) => each >= 2)) {
      expect(change(value(index, -6_000n))).not.toBe(true);
      expect(change(tokens(index, -1n))).not.toBe(true);
      // Its fee, which stands as many places from the end as the order has before it.
      expect(change(value(last - index, -1n))).not.toBe(true);
    }
    const strike = kind === 'call' ? tokens(0, -1n) : value(0, -1n);
    expect(change(strike)).not.toBe(true);
  });
});

describe('an option that is smaller than the least that an order swaps', () => {
  const small = (kind: 'call' | 'put'): OptionCoin => {
    const { terms } = option(kind);
    return kind === 'call'
      ? { terms: { ...terms, strike: dollars(100) }, coin: coin(sats(1_500_000)) }
      : { terms: { ...terms, strike: sats(500_000) }, coin: coin(dollars(400, 1_500)) };
  };
  const settleSmall = (kind: 'call' | 'put') =>
    sign(
      core('settleThrough', {
        option: small(kind),
        holder: holder.publicKey,
        liquidity: { orders: [order(kind === 'call' ? 'buy' : 'sell', PRICE, 2)] },
        marginBps: 50,
        time: END + 12 * HOUR - 600,
        wallet: [owned(keeper, sats(20_000))],
        keeper: keeper.publicKey,
        prompt,
      }),
    );

  it('gives what the order brings beyond the strike to the holder', () => {
    // The order swaps 0.01 BCH for 2 dollars, and the strike is half of it.
    const call = settleSmall('call');
    expect(verify(call)).toBe(true);
    expect(paidTo(call, holder).tokens).toBe(100n);
    const put = settleSmall('put');
    expect(verify(put)).toBe(true);
    expect(paidTo(put, holder).satoshis).toBeGreaterThan(480_000n);
    for (const settled of [call, put]) expect(paidTo(settled, keeper).satoshis).toBeLessThan(27_000n);
  });
});

describe('somebody who buys or sells right away', () => {
  const orders = [order('sell', 20_100, 1), order('sell', 20_000, 0.5), order('buy', 19_900, 1)];
  const trade = (deal: 'buy' | 'sell', satoshis: number, most = 20) =>
    core('tradeNow', { orders, deal, satoshis: `${satoshis}`, most });
  const fill = ({ fills }: SpotPlan) => {
    const wallet = [owned(keeper, sats(2 * BCH)), owned(keeper, dollars(50_000))];
    return sign(core('fillSpot', { fills, taker: keeper.publicKey, wallet, prompt }));
  };

  it('fills the orders with the best prices, and gets what the plan says', () => {
    const plan = trade('buy', BCH);
    expect(plan).toMatchObject({ satoshis: `${BCH}`, tokens: '20050', fee: '100000' });
    expect(plan.fills.map(({ order }) => order.terms.price)).toEqual(['20000', '20100']);
    const bought = fill(plan);
    expect(verify(bought)).toBe(true);
    expect(paidTo(bought, keeper).tokens).toBe(50_000n - 20_050n);
    // The coin with the dollars is enough, so the other one stays where it is.
    expect(paidTo(bought, keeper).satoshis).toBeGreaterThan(99_890_000n);
    expect(paidTo(bought, keeper).satoshis).toBeLessThan(99_901_000n);

    const sold = fill(trade('sell', BCH / 2));
    expect(verify(sold)).toBe(true);
    expect(paidTo(sold, keeper).tokens).toBe(9_950n);
  });

  it('gets less when there is not enough', () => {
    expect(trade('buy', 9 * BCH).satoshis).toBe(`${1.5 * BCH}`);
    // With one fill the larger order takes the place of the better one.
    expect(trade('buy', BCH, 1)).toMatchObject({ satoshis: `${BCH}`, tokens: '20100' });
    expect(trade('buy', 1.2 * BCH, 1).satoshis).toBe(`${BCH}`);
    expect(trade('buy', 1_000)).toEqual({ fills: [], satoshis: '0', tokens: '0', fee: '0' });
  });
});

describe('orders and pools without an option', () => {
  const cross = (found: Liquidity, least = 0) =>
    sign(
      core('crossSpot', {
        liquidity: found,
        least: `${least}`,
        own: keeper.publicKey,
        prompt,
      }),
    );

  it('fills orders that fit each other and keeps the difference', () => {
    const found = { orders: [order('sell', 20_000, 1), order('sell', 20_050, 1), order('buy', 20_300, 1.5)] };
    const crossed = cross(found);
    expect(verify(crossed)).toBe(true);
    // The difference pays for the transaction, so it takes no coin of the solver.
    expect(crossed.transaction.inputs.length).toBe(3);
    expect(paidTo(crossed, keeper).satoshis).toBeGreaterThan(1_200_000n);
    expect(() => cross(found, 10_000_000)).toThrow('No orders here fit each other.');
  });

  it('sells to a pool what an order sells for less, and the other way round', () => {
    expect(verify(cross({ orders: [order('sell', 20_000, 1)], pools: [pool(1_000, 20_300)] }))).toBe(true);
    expect(verify(cross({ orders: [order('buy', 20_000, 1)], pools: [pool(1_000, 19_700)] }))).toBe(true);
  });

  it('fills many at once within what the network takes', () => {
    const sells = Array.from({ length: 20 }, (_, index) => order('sell', 20_000 + index, 0.25));
    const buys = Array.from({ length: 20 }, (_, index) => order('buy', 20_400 - index, 0.25));
    const crossed = cross({ orders: [...sells, ...buys] });
    expect(crossed.transaction.inputs.length).toBeGreaterThan(38);
    expect(encodeTransaction(crossed.transaction).length).toBeLessThan(40_000);
    expect(verify(crossed)).toBe(true);
  });

  it('locks a pool the way its owner did', () => {
    const { ownerHash, coin: held } = pool(100, PRICE);
    const crossed = cross({ orders: [order('sell', 19_000, 1)], pools: [{ ownerHash, coin: held }] });
    const { redeem, locking } = poolScript(ownerHash);
    const index = crossed.sourceOutputs.findIndex((source) => binToHex(source.lockingBytecode) === locking);
    expect(index).toBeGreaterThanOrEqual(0);
    expect(binToHex(crossed.transaction.inputs[index].unlockingBytecode)).toBe(`44${binToHex(redeem)}`);
    expect(crossed.transaction.version).toBe(2);
    const moved = output(index, (changed) => {
      changed.lockingBytecode = keeper.lockingBytecode;
    });
    moved(crossed);
    expect(verify(crossed)).not.toBe(true);
  });
});
