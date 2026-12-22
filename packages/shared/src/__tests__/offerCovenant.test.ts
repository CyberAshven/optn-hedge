import fs from 'node:fs';
import {
  binToHex,
  encodeTransaction,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  numberToBinUint32LE,
  secp256k1,
  sha256,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { createVirtualMachineBch2026 } from 'libauth-vm';
import { describe, expect, it } from 'vitest';
import {
  OFFER_LONG_EXTRA_COST_SATOSHIS,
  OFFER_TX_COST_SATOSHIS,
  assertValidOfferTerms,
  buildFillTransaction,
  buildOfferCancelTransaction,
  buildOfferFundingTransaction,
  buildOfferRefundTransaction,
  decodeOfferAnnouncement,
  decodeOfferSpend,
  encodeOfferAnnouncement,
  offerCancelUnlocking,
  offerFillUnlocking,
  offerLockingBytecode,
  offerRedeemScript,
  offerSpendLimit,
  ownerLockingBytecode,
  p2pkhLockingBytecode,
  requiredOfferSatoshis,
  type FillPlan,
  type HedgeParty,
  type OfferTerms,
  type StartMessage,
} from '../offerCovenant.js';

const artifact = JSON.parse(
  fs.readFileSync(new URL('../../../../contracts/offer.artifact.json', import.meta.url), 'utf8'),
) as { debug: { requires: Array<{ ip: number; message?: string }> } };

const vm = createVirtualMachineBch2026(true);

type Prepared = { transaction: TransactionCommon; sourceOutputs: Array<Input & Output> };

/** Runs one input; true, or the message of the `require` that failed (or the VM's own error). */
function run({ transaction, sourceOutputs }: Prepared, inputIndex: number): true | string {
  const states = vm.debug({ inputIndex, sourceOutputs, transaction } as never) as Array<{
    ip: number;
    error?: string;
  }>;
  const last = states[states.length - 1];
  const verdict = vm.stateSuccess(last as never);
  if (verdict === true) return true;
  const failed = states.find((state) => state.error !== undefined);
  // The state that carries the error has already moved past the failing instruction.
  const named = artifact.debug.requires.find(
    (entry) => entry.message && failed && (entry.ip === failed.ip - 1 || entry.ip === failed.ip),
  );
  return named?.message ?? String(verdict);
}

/** Whole-transaction check including standardness and signatures of every input. */
function verifyAll(prepared: Prepared): true | string {
  return vm.verify(prepared as never) as true | string;
}

function key(seed: number): { priv: Uint8Array; pub: string; party: HedgeParty } {
  const priv = new Uint8Array(32).fill(seed);
  const pub = secp256k1.derivePublicKeyCompressed(priv) as Uint8Array;
  return { priv, pub: binToHex(pub), party: { pubkey: binToHex(pub), publicKeyHash: hash160(pub) } };
}

const oracle = key(7);
const maker = key(11);
const otherMaker = key(12);
const taker = key(13);
const T0 = 1_800_000_000;
const PRICE = 17_985;

function message(
  timestamp: number,
  price: number,
  options: { signer?: Uint8Array; priceSequence?: number } = {},
): StartMessage {
  const raw = new Uint8Array(16);
  const view = new DataView(raw.buffer);
  view.setInt32(0, timestamp, true);
  view.setInt32(4, 1234, true);
  view.setInt32(8, options.priceSequence ?? 1200, true);
  view.setInt32(12, price, true);
  return {
    messageHex: binToHex(raw),
    signatureHex: binToHex(
      secp256k1.signMessageHashSchnorr(options.signer ?? oracle.priv, sha256.hash(raw)) as Uint8Array,
    ),
  };
}

function terms(overrides: Partial<OfferTerms> = {}): OfferTerms {
  const side = overrides.side ?? 'short';
  return {
    ownerPubkey: maker.pub,
    side,
    oraclePublicKey: oracle.pub,
    nominalUnitsPerLot: 1_000,
    lowLiquidationBps: 5_000,
    highLiquidationBps: 100_000,
    isSimpleHedge: true,
    durationInSeconds: 604_800,
    limitPremiumBps: 25,
    feeBps: side === 'short' ? 60 : 0,
    fixedCostSatoshis:
      OFFER_TX_COST_SATOSHIS + (side === 'long' ? OFFER_LONG_EXTRA_COST_SATOSHIS : 0),
    minStartPrice: 17_000,
    maxStartPrice: 19_000,
    validFrom: T0,
    validUntil: T0 + 86_400,
    refundTime: T0 + 90_000,
    minFillLots: 2,
    lots: 10,
    ...overrides,
  };
}

const coinOf = (t: OfferTerms, tag: number, extra = 0n) => ({
  txid: tag.toString(16).padStart(2, '0').repeat(32),
  vout: 0,
  satoshis: requiredOfferSatoshis(t) + extra,
});

const takerCoins = (satoshis: bigint, count = 1) =>
  Array.from({ length: count }, (_, index) => ({
    txid: 'ee'.repeat(32),
    vout: index,
    satoshis,
    lockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
  }));

const feeOutput = (valueSatoshis: bigint): Output => ({
  lockingBytecode: p2pkhLockingBytecode(new Uint8Array(20).fill(0x99)),
  valueSatoshis,
});

/** Signs the ordinary P2PKH inputs with the taker key. */
function signCoins(prepared: Prepared, priv = taker.priv): Prepared {
  const pub = secp256k1.derivePublicKeyCompressed(priv) as Uint8Array;
  const inputs = prepared.transaction.inputs.map((input, inputIndex) => {
    if (input.unlockingBytecode.length > 0) return input;
    const digest = hash256(
      generateSigningSerializationBCH(
        { inputIndex, sourceOutputs: prepared.sourceOutputs, transaction: prepared.transaction },
        {
          coveredBytecode: prepared.sourceOutputs[inputIndex].lockingBytecode,
          signingSerializationType: Uint8Array.of(0x41),
        },
      ),
    );
    const signature = secp256k1.signMessageHashSchnorr(priv, digest) as Uint8Array;
    return {
      ...input,
      unlockingBytecode: Uint8Array.of(65, ...signature, 0x41, 33, ...pub),
    };
  });
  return { ...prepared, transaction: { ...prepared.transaction, inputs } };
}

function takeShort(
  t: OfferTerms,
  options: { lots?: number; start?: StartMessage; extra?: bigint; fee?: bigint } = {},
): FillPlan {
  return buildFillTransaction({
    shape: t,
    short: { kind: 'offer', terms: t, coin: coinOf(t, 0xaa, options.extra) },
    long: {
      kind: 'coins',
      party: taker.party,
      coins: takerCoins(100_000_000n),
      changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
    },
    start: options.start ?? message(T0 + 60, PRICE),
    lots: options.lots ?? t.lots,
    premiumBps: t.limitPremiumBps,
    feeOutputs: [feeOutput(options.fee ?? 20_000n)],
  });
}

function takeLong(t: OfferTerms, options: { lots?: number; coins?: number } = {}): FillPlan {
  return buildFillTransaction({
    shape: t,
    short: {
      kind: 'coins',
      party: taker.party,
      coins: takerCoins(100_000_000n, options.coins ?? 1),
      changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
    },
    long: { kind: 'offer', terms: t, coin: coinOf(t, 0xbb) },
    start: message(T0 + 60, PRICE),
    lots: options.lots ?? t.lots,
    premiumBps: t.limitPremiumBps,
    feeOutputs: [feeOutput(20_000n)],
  });
}

function withOutputs(plan: Prepared, edit: (outputs: Output[]) => void): Prepared {
  const outputs = plan.transaction.outputs.map((output) => ({ ...output }));
  edit(outputs);
  return { ...plan, transaction: { ...plan.transaction, outputs } };
}

/** Replaces the unlocking script of a covenant input, keeping the rest of the transaction. */
function withUnlocking(plan: Prepared, index: number, unlockingBytecode: Uint8Array): Prepared {
  const inputs = plan.transaction.inputs.map((input, i) => (i === index ? { ...input, unlockingBytecode } : input));
  return { ...plan, transaction: { ...plan.transaction, inputs } };
}

describe('offer covenant: fills', () => {
  it('fills a whole short offer against a taker, change back to the owner', () => {
    const t = terms();
    const signed = signCoins(takeShort(t));
    expect(verifyAll(signed)).toBe(true);
    expect(run(signed, 0)).toBe(true);
    expect(binToHex(signed.transaction.outputs[1].lockingBytecode)).toBe(binToHex(ownerLockingBytecode(t)));
    const size = BigInt(encodeTransaction(signed.transaction).length);
    expect((signed as unknown as FillPlan).minerFeeSatoshis).toBeGreaterThanOrEqual(size);
    expect((signed as unknown as FillPlan).minerFeeSatoshis).toBeLessThan(size + 40n);
  });

  it('fills a whole long offer, also when the taker brings several coins', () => {
    const t = terms({ side: 'long', limitPremiumBps: -10 });
    expect(verifyAll(signCoins(takeLong(t)))).toBe(true);
    expect(verifyAll(signCoins(takeLong(t, { coins: 3 })))).toBe(true);
  });

  it('matches two resting offers without anyone signing', () => {
    const short = terms({ limitPremiumBps: 40, lots: 6 });
    const long = terms({ side: 'long', ownerPubkey: otherMaker.pub, limitPremiumBps: 10, lots: 9 });
    const plan = buildFillTransaction({
      shape: short,
      short: { kind: 'offer', terms: short, coin: coinOf(short, 0xaa) },
      long: { kind: 'offer', terms: long, coin: coinOf(long, 0xbb) },
      start: message(T0 + 600, PRICE),
      lots: 6,
      premiumBps: 25,
      feeOutputs: [feeOutput(9_000n)],
    });
    expect(verifyAll(plan)).toBe(true);
    // The long offer keeps 3 lots under the same terms.
    expect(plan.remainders.long?.terms).toEqual({ ...long, lots: 3 });
    expect(binToHex(plan.transaction.outputs[2].lockingBytecode)).toBe(
      binToHex(offerLockingBytecode({ ...long, lots: 3 })),
    );
    expect(plan.remainders.short).toBeUndefined();
    // Both cleared inside their limits, so both get more back than the covenant demands.
    expect(plan.shortPays).toBeLessThan(offerSpendLimit(short, BigInt(PRICE), 6));
    expect(plan.longPays).toBeLessThan(offerSpendLimit(long, BigInt(PRICE), 6));
  });

  it('fills the remainder of a partial fill until nothing is left', () => {
    const t = terms({ lots: 7, minFillLots: 3 });
    const first = takeShort(t, { lots: 3, fee: 5_000n });
    expect(verifyAll(signCoins(first))).toBe(true);
    const rest = first.remainders.short!;
    expect(rest.terms.lots).toBe(4);
    const second = buildFillTransaction({
      shape: t,
      short: { kind: 'offer', terms: rest.terms, coin: { txid: '12'.repeat(32), vout: 1, satoshis: rest.satoshis } },
      long: {
        kind: 'coins',
        party: taker.party,
        coins: takerCoins(100_000_000n),
        changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
      },
      start: message(T0 + 120, t.minStartPrice),
      lots: 4,
      premiumBps: t.limitPremiumBps,
      feeOutputs: [feeOutput(5_000n)],
    });
    expect(verifyAll(signCoins(second))).toBe(true);
    expect(second.remainders.short).toBeUndefined();
  });

  it('works for leveraged shapes, negative premiums and the edges of the price range', () => {
    const shapes = [
      { lowLiquidationBps: 5_000, highLiquidationBps: 20_000, isSimpleHedge: false },
      { lowLiquidationBps: 7_500, highLiquidationBps: 100_000, isSimpleHedge: false },
      { lowLiquidationBps: 5_000, highLiquidationBps: 100_000, isSimpleHedge: true },
    ];
    for (const shape of shapes) {
      for (const price of [17_000, 17_001, 18_999, 19_000]) {
        for (const limitPremiumBps of [-120, -1, 0, 1, 16, 17, 300]) {
          const short = terms({ ...shape, limitPremiumBps });
          const plan = signCoins(takeShort(short, { start: message(T0, price) }));
          expect(run(plan, 0), JSON.stringify({ shape, price, limitPremiumBps })).toBe(true);
          const long = terms({ ...shape, side: 'long', limitPremiumBps });
          expect(run(signCoins(takeLong(long)), 1)).toBe(true);
        }
      }
    }
  });
});

describe('offer covenant: what a filler cannot do', () => {
  const t = terms();
  const start = message(T0 + 60, PRICE);
  const plan = takeShort(t, { extra: 50_000n });
  const refill = (args: Partial<Parameters<typeof offerFillUnlocking>[0]>): Prepared =>
    withUnlocking(
      plan,
      0,
      offerFillUnlocking({ terms: t, start, counterparty: taker.party, lots: t.lots, ...args }),
    );
  /** Largest amount the covenant lets the filler keep, taken from the change output. */
  const cheapest = (() => {
    const owed = plan.sourceOutputs[0].valueSatoshis - offerSpendLimit(t, BigInt(PRICE), t.lots);
    return withOutputs(plan, (outputs) => {
      outputs[1].valueSatoshis = owed;
    });
  })();

  it('accepts exactly the spend limit and rejects one satoshi more', () => {
    expect(run(plan, 0)).toBe(true);
    expect(run(cheapest, 0)).toBe(true);
    expect(run(withOutputs(cheapest, (o) => void (o[1].valueSatoshis -= 1n)), 0)).toBe('change amount');
  });

  it('rejects change to somebody else or no change output', () => {
    expect(run(withOutputs(plan, (o) => void (o[1].lockingBytecode = feeOutput(0n).lockingBytecode)), 0)).toBe(
      'change address',
    );
    expect(run(withOutputs(plan, (o) => void o.splice(1)), 0)).not.toBe(true);
  });

  it('rejects any change to the contract output', () => {
    const wrong: Array<[string, (outputs: Output[]) => void]> = [
      ['contract amount', (o) => void (o[0].valueSatoshis -= 1n)],
      ['contract amount', (o) => void (o[0].valueSatoshis += 1n)],
      ['contract terms', (o) => void (o[0].lockingBytecode = Uint8Array.of(...o[0].lockingBytecode.slice(0, 34), 0x88))],
      ['contract terms', (o) => void (o[0].lockingBytecode = o[1].lockingBytecode)],
    ];
    for (const [reason, edit] of wrong) expect(run(withOutputs(plan, edit), 0)).toBe(reason);
  });

  it('rejects a contract built with other terms than the unlocking arguments', () => {
    expect(run(refill({ counterparty: otherMaker.party }), 0)).toBe('contract terms');
    expect(run(refill({ start: message(T0 + 61, PRICE) }), 0)).toBe('contract terms');
    expect(run(refill({ start: message(T0 + 60, PRICE + 1) }), 0)).toBe('contract terms');
    expect(run(refill({ lots: t.lots - 1 }), 0)).toBe('contract terms');
  });

  it('rejects malformed arguments', () => {
    const long = { ...taker.party, publicKeyHash: new Uint8Array(21) };
    const short = { ...taker.party, publicKeyHash: new Uint8Array(19) };
    expect(run(refill({ counterparty: long }), 0)).toBe('counterparty hash length');
    expect(run(refill({ counterparty: short }), 0)).toBe('counterparty hash length');
    expect(run(refill({ counterparty: { ...taker.party, pubkey: `${taker.pub}00` } }), 0)).toBe(
      'counterparty key length',
    );
    expect(run(refill({ counterparty: { ...taker.party, pubkey: taker.pub.slice(2) } }), 0)).toBe(
      'counterparty key length',
    );
    const padded = hexToBin(`${start.messageHex}00`);
    const signature = secp256k1.signMessageHashSchnorr(oracle.priv, sha256.hash(padded)) as Uint8Array;
    expect(
      run(refill({ start: { messageHex: binToHex(padded), signatureHex: binToHex(signature) } }), 0),
    ).toBe('message length');
  });

  it('rejects prices the oracle did not sign and metadata messages', () => {
    const forged = message(T0 + 60, PRICE, { signer: taker.priv });
    expect(run(refill({ start: forged }), 0)).not.toBe(true);
    expect(run(refill({ start: { ...start, signatureHex: '' } }), 0)).toBe('oracle signature');
    for (const priceSequence of [0, -1, -5]) {
      expect(run(refill({ start: message(T0 + 60, PRICE, { priceSequence }) }), 0)).toBe('not a price message');
    }
  });

  it('enforces the time window and the price range to the unit', () => {
    const at = (timestamp: number, price: number) => {
      // Assemble the transaction by hand: the builder refuses these itself.
      const open = { ...t, validFrom: 500_000_000, validUntil: 0x7fffffff, minStartPrice: 100, maxStartPrice: 0x7ffffff };
      const loose = buildFillTransaction({
        shape: t,
        short: { kind: 'offer', terms: open, coin: { ...coinOf(t, 0xaa), satoshis: 10_000_000_000n } },
        long: {
          kind: 'coins',
          party: taker.party,
          coins: takerCoins(10_000_000_000n),
          changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
        },
        start: message(timestamp, price),
        lots: t.lots,
        premiumBps: t.limitPremiumBps,
        feeOutputs: [],
      });
      const unlocking = offerFillUnlocking({
        terms: t,
        start: message(timestamp, price),
        counterparty: taker.party,
        lots: t.lots,
      });
      const prepared = withUnlocking(loose, 0, unlocking);
      prepared.sourceOutputs[0] = { ...prepared.sourceOutputs[0], lockingBytecode: offerLockingBytecode(t) };
      return run(prepared, 0);
    };
    expect(at(t.validFrom, PRICE)).toBe(true);
    expect(at(t.validFrom - 1, PRICE)).toBe('message too early');
    expect(at(t.validUntil, PRICE)).toBe(true);
    expect(at(t.validUntil + 1, PRICE)).toBe('message too late');
    expect(at(T0, t.minStartPrice)).toBe(true);
    expect(at(T0, t.minStartPrice - 1)).toBe('price below range');
    expect(at(T0, t.maxStartPrice)).toBe(true);
    expect(at(T0, t.maxStartPrice + 1)).toBe('price above range');
  });

  it('enforces the minimum fill and refuses more lots than offered', () => {
    const fill = (lots: number): string | true => {
      const loose = { ...t, minFillLots: 1, lots: 50 };
      const big = buildFillTransaction({
        shape: t,
        short: { kind: 'offer', terms: loose, coin: coinOf(loose, 0xaa) },
        long: {
          kind: 'coins',
          party: taker.party,
          coins: takerCoins(1_000_000_000n),
          changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
        },
        start,
        lots,
        premiumBps: t.limitPremiumBps,
        feeOutputs: [],
      });
      const prepared = withUnlocking(
        withOutputs(big, (outputs) => {
          const rest = t.lots - lots;
          outputs[1].lockingBytecode =
            rest > 0 ? offerLockingBytecode({ ...t, lots: rest }) : ownerLockingBytecode(t);
        }),
        0,
        offerFillUnlocking({ terms: t, start, counterparty: taker.party, lots }),
      );
      prepared.sourceOutputs[0] = { ...prepared.sourceOutputs[0], lockingBytecode: offerLockingBytecode(t) };
      return run(prepared, 0);
    };
    expect(fill(1)).toBe('fill too small');
    expect(fill(2)).toBe(true);
    expect(fill(9)).toBe(true);
    expect(fill(10)).toBe(true);
    expect(fill(11)).toBe('fill too large');
  });

  it('keeps every other term in the remainder and its coins', () => {
    const partial = takeShort(t, { lots: 4, fee: 5_000n });
    expect(run(partial, 0)).toBe(true);
    const swap = (remainder: OfferTerms) =>
      run(withOutputs(partial, (o) => void (o[1].lockingBytecode = offerLockingBytecode(remainder))), 0);
    expect(swap({ ...t, lots: 6 })).toBe(true);
    expect(swap({ ...t, lots: 5 })).toBe('remainder terms');
    expect(swap({ ...t, lots: 7 })).toBe('remainder terms');
    expect(swap({ ...t, lots: 6, limitPremiumBps: 26 })).toBe('remainder terms');
    expect(swap({ ...t, lots: 6, ownerPubkey: taker.pub })).toBe('remainder terms');
    expect(run(withOutputs(partial, (o) => void (o[1].lockingBytecode = ownerLockingBytecode(t))), 0)).toBe(
      'remainder terms',
    );
    const owed = partial.sourceOutputs[0].valueSatoshis - offerSpendLimit(t, BigInt(PRICE), 4);
    expect(run(withOutputs(partial, (o) => void (o[1].valueSatoshis = owed)), 0)).toBe(true);
    expect(run(withOutputs(partial, (o) => void (o[1].valueSatoshis = owed - 1n)), 0)).toBe('remainder amount');
  });

  it('rejects tokens on the outputs it checks', () => {
    const token = { amount: 1n, category: new Uint8Array(32).fill(5) };
    expect(run(withOutputs(plan, (o) => void (o[0].token = token)), 0)).toBe('contract carries a token');
    expect(run(withOutputs(plan, (o) => void (o[1].token = token)), 0)).toBe('change carries a token');
    const partial = takeShort(t, { lots: 4, fee: 5_000n });
    expect(run(withOutputs(partial, (o) => void (o[1].token = token)), 0)).toBe('remainder carries a token');
  });

  it('gives each offer its own input and output, so one change output never serves two offers', () => {
    // Same short offer placed at input 1.
    const moved: Prepared = {
      transaction: {
        ...plan.transaction,
        inputs: [plan.transaction.inputs[1], plan.transaction.inputs[0]],
      },
      sourceOutputs: [plan.sourceOutputs[1], plan.sourceOutputs[0]],
    };
    expect(run(moved, 1)).toBe('offer input index');
    // Two short offers with identical terms in one transaction: the second one refuses.
    const twin = plan.sourceOutputs[0];
    const doubled: Prepared = {
      transaction: {
        ...plan.transaction,
        inputs: [...plan.transaction.inputs, { ...plan.transaction.inputs[0], outpointIndex: 9 }],
      },
      sourceOutputs: [...plan.sourceOutputs, { ...twin, outpointIndex: 9 }],
    };
    expect(run(doubled, 0)).toBe(true);
    expect(run(doubled, 2)).toBe('offer input index');
    // A long offer refuses input 0.
    const long = terms({ side: 'long' });
    const longPlan = takeLong(long);
    expect(
      run(
        {
          transaction: {
            ...longPlan.transaction,
            inputs: [longPlan.transaction.inputs[1], longPlan.transaction.inputs[0]],
          },
          sourceOutputs: [longPlan.sourceOutputs[1], longPlan.sourceOutputs[0]],
        },
        0,
      ),
    ).toBe('offer input index');
  });

  it('needs no change output when less than dust is owed, and one from 546 sats on', () => {
    const exact = (owed: bigint): string | true => {
      const limit = offerSpendLimit(t, BigInt(PRICE), t.lots);
      const prepared = withOutputs(plan, (o) => void (o[1] = feeOutput(1_000n)));
      prepared.sourceOutputs = prepared.sourceOutputs.map((s, i) =>
        i === 0 ? { ...s, valueSatoshis: limit + owed } : s,
      );
      return run(prepared, 0);
    };
    expect(exact(0n)).toBe(true);
    expect(exact(545n)).toBe(true);
    expect(exact(546n)).toBe('change address');
  });
});

describe('offer covenant: cancel', () => {
  const t = terms();
  const sign = (priv: Uint8Array): Prepared => {
    const plan = buildOfferCancelTransaction({ terms: t, coin: coinOf(t, 0xaa) });
    const digest = hash256(
      generateSigningSerializationBCH(
        { inputIndex: 0, sourceOutputs: plan.sourceOutputs, transaction: plan.transaction },
        { coveredBytecode: plan.redeemScript, signingSerializationType: Uint8Array.of(0x41) },
      ),
    );
    const signature = Uint8Array.of(...(secp256k1.signMessageHashSchnorr(priv, digest) as Uint8Array), 0x41);
    return withUnlocking(plan, 0, offerCancelUnlocking(t, signature));
  };

  it('returns the coins to the owner with the owner signature only', () => {
    const cancelled = sign(maker.priv);
    expect(verifyAll(cancelled)).toBe(true);
    const fee = cancelled.sourceOutputs[0].valueSatoshis - cancelled.transaction.outputs[0].valueSatoshis;
    expect(fee).toBe(BigInt(encodeTransaction(cancelled.transaction).length));
    expect(run(sign(taker.priv), 0)).not.toBe(true);
    expect(run(withUnlocking(cancelled, 0, offerCancelUnlocking(t, new Uint8Array())), 0)).toBe('owner signature');
  });
});

describe('offer covenant: refund', () => {
  const t = terms();
  const refund = (): Prepared => buildOfferRefundTransaction({ terms: t, coin: coinOf(t, 0xaa) });
  const withLocktime = (plan: Prepared, locktime: number, sequenceNumber = 0xfffffffe): Prepared => ({
    ...plan,
    transaction: {
      ...plan.transaction,
      locktime,
      inputs: plan.transaction.inputs.map((input) => ({ ...input, sequenceNumber })),
    },
  });

  it('is open to anyone from the refund time on and not before', () => {
    expect(verifyAll(refund())).toBe(true);
    expect(run(withLocktime(refund(), t.refundTime - 1), 0)).toBe('not refundable yet');
    expect(run(withLocktime(refund(), t.refundTime + 1), 0)).toBe(true);
    // A final sequence number would switch the locktime off.
    expect(run(withLocktime(refund(), t.refundTime, 0xffffffff), 0)).not.toBe(true);
    // Block heights are not times.
    expect(run(withLocktime(refund(), 499_999_999), 0)).not.toBe(true);
  });

  it('pays the owner all but the capped miner fee, alone in its transaction', () => {
    const value = coinOf(t, 0xaa).satoshis;
    const paying = (satoshis: bigint) => run(withOutputs(refund(), (o) => void (o[0].valueSatoshis = satoshis)), 0);
    expect(paying(value - 2_500n)).toBe(true);
    expect(paying(value - 2_501n)).toBe('refund amount');
    expect(run(withOutputs(refund(), (o) => void (o[0].lockingBytecode = feeOutput(0n).lockingBytecode)), 0)).toBe(
      'refund address',
    );
    const token = { amount: 1n, category: new Uint8Array(32).fill(5) };
    expect(run(withOutputs(refund(), (o) => void (o[0].token = token)), 0)).toBe('refund carries a token');
    const single = refund();
    const two: Prepared = {
      transaction: {
        ...single.transaction,
        inputs: [...single.transaction.inputs, { ...single.transaction.inputs[0], outpointIndex: 1 }],
      },
      sourceOutputs: [...single.sourceOutputs, { ...single.sourceOutputs[0], outpointIndex: 1 }],
    };
    expect(run(two, 0)).toBe('refund must be alone');
  });
});

describe('offer terms, announcement and funding', () => {
  it('round-trips the terms through the OP_RETURN and stays within the relay limit', () => {
    for (const t of [
      terms(),
      terms({ side: 'long', limitPremiumBps: -321, isSimpleHedge: false, highLiquidationBps: 20_000 }),
      terms({ lots: 100_000, minFillLots: 100_000 }),
    ]) {
      const output = encodeOfferAnnouncement(t);
      expect(output.length).toBeLessThanOrEqual(223);
      expect(decodeOfferAnnouncement(output)).toEqual(t);
    }
  });

  it('ignores other outputs and invalid terms', () => {
    const good = encodeOfferAnnouncement(terms());
    expect(decodeOfferAnnouncement(good.slice(0, -1))).toBeNull();
    expect(decodeOfferAnnouncement(Uint8Array.of(...good, 0))).toBeNull();
    const otherTag = good.slice();
    otherTag[2] ^= 1;
    expect(decodeOfferAnnouncement(otherTag)).toBeNull();
    const badFlags = good.slice();
    badFlags[8 + 33] = 4;
    expect(decodeOfferAnnouncement(badFlags)).toBeNull();
    const zeroLots = good.slice();
    zeroLots.set(numberToBinUint32LE(0), zeroLots.length - 4);
    expect(decodeOfferAnnouncement(zeroLots)).toBeNull();
  });

  it('refuses a window longer than half the contract and prices that break minimal pushes', () => {
    const day = terms({ durationInSeconds: 86_400, validUntil: T0 + 43_200, refundTime: T0 + 43_200 });
    expect(() => assertValidOfferTerms(day)).not.toThrow();
    expect(() => assertValidOfferTerms({ ...day, refundTime: T0 + 43_201 })).toThrow(/half the contract/);
    // 50% of 33 rounds to 17, of 32 to 16 (a single-byte push AnyHedge could never reveal).
    expect(() => assertValidOfferTerms(terms({ minStartPrice: 33 }))).not.toThrow();
    expect(() => assertValidOfferTerms(terms({ minStartPrice: 32 }))).toThrow(/too low/);
  });

  it('funds the offer so that it can be filled in minimum steps at the lowest price', () => {
    const t = terms({ lots: 10, minFillLots: 3, side: 'long', limitPremiumBps: -50, isSimpleHedge: false });
    const funding = buildOfferFundingTransaction({
      terms: t,
      coins: takerCoins(200_000_000n),
      changeLockingBytecode: ownerLockingBytecode(t),
    });
    expect(verifyAll(signCoins(funding))).toBe(true);
    expect(decodeOfferAnnouncement(funding.transaction.outputs[1].lockingBytecode)).toEqual(t);

    let open = { terms: t, coin: { txid: 'cd'.repeat(32), vout: 0, satoshis: funding.satoshis } };
    for (const lots of [3, 3, 4]) {
      const plan = buildFillTransaction({
        shape: t,
        short: {
          kind: 'coins',
          party: taker.party,
          coins: takerCoins(100_000_000n),
          changeLockingBytecode: p2pkhLockingBytecode(taker.party.publicKeyHash),
        },
        long: { kind: 'offer', ...open },
        start: message(T0 + 60, t.minStartPrice),
        lots,
        premiumBps: t.limitPremiumBps,
        feeOutputs: [],
      });
      // Worst case: the filler keeps everything the covenant allows.
      const limit = offerSpendLimit(open.terms, BigInt(t.minStartPrice), lots);
      const greedy = withOutputs(plan, (outputs) => {
        outputs[2].valueSatoshis = open.coin.satoshis - limit;
      });
      expect(run(greedy, 1)).toBe(true);
      open = {
        terms: { ...open.terms, lots: open.terms.lots - lots },
        coin: { txid: 'cd'.repeat(32), vout: 2, satoshis: open.coin.satoshis - limit },
      };
    }
    expect(open.terms.lots).toBe(0);
    expect(open.coin.satoshis).toBeGreaterThanOrEqual(0n);
  });

  it('reads back how an offer was spent', () => {
    const t = terms();
    const start = message(T0 + 60, PRICE);
    const plan = takeShort(t, { lots: 4, start, fee: 5_000n });
    expect(decodeOfferSpend(plan.transaction.inputs[0].unlockingBytecode)).toEqual({
      kind: 'fill',
      lots: 4,
      start,
      counterparty: taker.party,
    });
    expect(decodeOfferSpend(offerCancelUnlocking(t, new Uint8Array(65).fill(1)))).toEqual({ kind: 'cancel' });
    expect(
      decodeOfferSpend(
        buildOfferRefundTransaction({ terms: t, coin: coinOf(t, 1) }).transaction.inputs[0].unlockingBytecode,
      ),
    ).toEqual({ kind: 'refund' });
  });

  it('keeps a covenant input under the 1,650-byte size every node relays', () => {
    const t = terms({ side: 'long', limitPremiumBps: -10_000 });
    const plan = takeLong(terms({ side: 'long' }));
    expect(plan.transaction.inputs[1].unlockingBytecode.length).toBeLessThan(1_650);
    expect(offerRedeemScript(t).length).toBeLessThan(1_000);
  });
});
