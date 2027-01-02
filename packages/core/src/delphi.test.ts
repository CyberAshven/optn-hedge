// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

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
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { parseExtendedJson } from '@wizardconnect/core';
import { describe, expect, it } from 'vitest';
import type { DelphiContract, Holding, OwnedCoin } from './core';
import { artifactOf, coreForTests, covenantCode, runInput, verify, type Spend } from './testing';

const core = await coreForTests();
const feedArtifact = artifactOf('delphi_feed');
const hedgeArtifact = artifactOf('delphi_hedge');
const optionArtifact = artifactOf('option');

const makeKey = (seed: number) => {
  const priv = new Uint8Array(32).fill(seed);
  const pub = secp256k1.derivePublicKeyCompressed(priv) as Uint8Array;
  const lockingBytecode = Uint8Array.of(0x76, 0xa9, 0x14, ...hash160(pub), 0x88, 0xac);
  const address = (lockingBytecodeToCashAddress({ prefix: 'bchtest', bytecode: lockingBytecode }) as { address: string }).address;
  return { priv, pub, publicKey: binToHex(pub), lockingBytecode, address };
};

const publisher = makeKey(21);
const shortParty = makeKey(22);
const longParty = makeKey(23);
const helper = makeKey(24);
const attacker = makeKey(25);
const CATEGORY = '11'.repeat(32);
const T0 = 1_800_000_000;
const HOUR = 3_600;
const FALLBACK = 21_600;

const feedInfo = core('delphiFeedInfo', {
  network: 'chipnet',
  category: CATEGORY,
  publisherPubkey: publisher.publicKey,
});

function encodeCommitment(params: {
  timestamp: number;
  feeWord?: number;
  sequence: number;
  priceCents: number;
  reserved?: number;
  medianTime?: number;
}): Uint8Array {
  const buf = new Uint8Array(26);
  const view = new DataView(buf.buffer);
  const ts = BigInt(params.timestamp);
  for (let i = 0; i < 6; i++) buf[i] = Number((ts >> BigInt(i * 8)) & 0xffn);
  view.setUint16(6, params.feeWord ?? 100, true);
  view.setUint32(8, params.sequence, true);
  view.setUint32(12, params.priceCents, true);
  view.setUint32(16, params.reserved ?? 18_596, true);
  const mtp = BigInt(params.medianTime ?? params.timestamp - 100);
  for (let i = 0; i < 6; i++) buf[20 + i] = Number((mtp >> BigInt(i * 8)) & 0xffn);
  return buf;
}

const feedSnapshot = (params: Parameters<typeof encodeCommitment>[0]) => ({
  timestamp: params.timestamp,
  feeWord: params.feeWord ?? 100,
  sequence: params.sequence,
  priceCents: params.priceCents,
  reserved: params.reserved ?? 18_596,
  medianTime: params.medianTime ?? params.timestamp - 100,
});

function feedOutput(
  valueSatoshis: bigint,
  commitment: Uint8Array,
  capability: 'none' | 'mutable' | 'minting' = 'mutable',
  categoryHex = CATEGORY,
  lockingHex = feedInfo.lockingBytecode,
  tokenAmount = 0n,
): Output {
  return {
    lockingBytecode: hexToBin(lockingHex),
    valueSatoshis,
    token: {
      amount: tokenAmount,
      category: hexToBin(categoryHex),
      nft: { capability, commitment },
    },
  };
}

function feedRedeemScript(pubkeyHex = publisher.publicKey): Uint8Array {
  const codeHex = covenantCode('delphi_feed_covenant');
  return Uint8Array.of(0x21, ...hexToBin(pubkeyHex), ...hexToBin(codeHex));
}

function pushBytes(data: Uint8Array): Uint8Array {
  if (data.length === 0) return Uint8Array.of(0x00);
  if (data.length <= 75) return Uint8Array.of(data.length, ...data);
  if (data.length <= 255) return Uint8Array.of(0x4c, data.length, ...data);
  return Uint8Array.of(0x4d, data.length & 0xff, (data.length >> 8) & 0xff, ...data);
}

function signInput(
  transaction: TransactionCommon,
  sourceOutputs: Output[],
  inputIndex: number,
  priv: Uint8Array,
  coveredBytecode: Uint8Array,
): Uint8Array {
  const hashType = 0x41;
  const preimage = generateSigningSerializationBCH(
    { transaction, inputIndex, sourceOutputs },
    { coveredBytecode, signingSerializationType: Uint8Array.of(hashType) },
  );
  const sig = secp256k1.signMessageHashSchnorr(priv, hash256(preimage)) as Uint8Array;
  return Uint8Array.of(...sig, hashType);
}

function makeContract(nominalUnits = 10, durationSeconds = 7_200, enableMutualRedemption = true): DelphiContract {
  return core('delphiPreview', {
    network: 'chipnet',
    terms: {
      mode: 'hedge',
      shortPayoutAddress: shortParty.address,
      longPayoutAddress: longParty.address,
      shortPublicKey: shortParty.publicKey,
      longPublicKey: longParty.publicKey,
      enableMutualRedemption,
      nominalUnits,
      durationSeconds,
      lowMultiplier: 0.75,
      highMultiplier: 1.5,
    },
    feed: { category: CATEGORY, publisherPubkey: publisher.publicKey },
    snapshot: feedSnapshot({ timestamp: T0, feeWord: 100, sequence: 1, priceCents: 20_000 }),
    nowMs: T0 * 1_000,
  }).contract;
}

function parseSpend(txHex: string, sources: Output[]): Spend {
  const tx = decodeTransactionCommon(hexToBin(txHex));
  if (typeof tx === 'string') throw new Error(tx);
  return { transaction: tx, sourceOutputs: sources };
}

function contractLocking(contract: DelphiContract): Uint8Array {
  const funding = core('delphiBuildFunding', {
    network: 'chipnet',
    contract,
    wallet: [{ txid: 'aa'.repeat(32), vout: 0, satoshis: '50000000', publicKey: shortParty.publicKey }],
    changeAddress: shortParty.address,
    prompt: 'fund',
  });
  const req = parseExtendedJson(funding.request) as { transaction: string };
  const tx = decodeTransactionCommon(hexToBin(req.transaction)) as TransactionCommon;
  return tx.outputs[0].lockingBytecode;
}

function makeFeedUseSpend(
  inValue: bigint,
  outValue: bigint,
  commitment: Uint8Array,
  options?: {
    inCap?: 'none' | 'mutable' | 'minting';
    outCap?: 'none' | 'mutable' | 'minting';
    outCategory?: string;
    outCommitment?: Uint8Array;
    outLocking?: string;
    inAmount?: bigint;
    outAmount?: bigint;
    noToken?: boolean;
  },
): Spend {
  const redeem = feedRedeemScript();
  const unlock = Uint8Array.of(0x00, ...pushBytes(redeem));
  const source: Output = options?.noToken
    ? { lockingBytecode: hexToBin(feedInfo.lockingBytecode), valueSatoshis: inValue }
    : feedOutput(inValue, commitment, options?.inCap ?? 'mutable', CATEGORY, feedInfo.lockingBytecode, options?.inAmount ?? 0n);
  const feeSource: Output = { lockingBytecode: helper.lockingBytecode, valueSatoshis: 20_000n };
  const out = feedOutput(
    outValue,
    options?.outCommitment ?? commitment,
    options?.outCap ?? 'mutable',
    options?.outCategory ?? CATEGORY,
    options?.outLocking ?? feedInfo.lockingBytecode,
    options?.outAmount ?? options?.inAmount ?? 0n,
  );
  const tx: TransactionCommon = {
    version: 2,
    inputs: [
      { outpointTransactionHash: hexToBin('22'.repeat(32)), outpointIndex: 0, sequenceNumber: 0xffffffff, unlockingBytecode: unlock },
      { outpointTransactionHash: hexToBin('23'.repeat(32)), outpointIndex: 0, sequenceNumber: 0xffffffff, unlockingBytecode: new Uint8Array() },
    ],
    outputs: [out],
    locktime: 0,
  };
  const sig = signInput(tx, [source, feeSource], 1, helper.priv, helper.lockingBytecode);
  tx.inputs[1].unlockingBytecode = Uint8Array.of(...pushBytes(sig), ...pushBytes(helper.pub));
  return { transaction: tx, sourceOutputs: [source, feeSource] };
}

function makeFeedUpdateSpend(
  prevCommitment: Uint8Array,
  nextCommitment: Uint8Array,
  outValue = 1_000n,
  inValue = 25_000n,
  signerPriv = publisher.priv,
  outCommitment?: Uint8Array,
  outLocking?: string,
  outCategory?: string,
  outAmount?: bigint,
): Spend {
  const redeem = feedRedeemScript();
  const source = feedOutput(inValue, prevCommitment);
  const out = feedOutput(outValue, outCommitment ?? nextCommitment, 'mutable', outCategory ?? CATEGORY, outLocking ?? feedInfo.lockingBytecode, outAmount ?? 0n);
  const tx: TransactionCommon = {
    version: 2,
    inputs: [{ outpointTransactionHash: hexToBin('22'.repeat(32)), outpointIndex: 0, sequenceNumber: 0xffffffff, unlockingBytecode: new Uint8Array() }],
    outputs: [out],
    locktime: 0,
  };
  const sig = signInput(tx, [source], 0, signerPriv, redeem);
  tx.inputs[0].unlockingBytecode = Uint8Array.of(...pushBytes(nextCommitment), ...pushBytes(sig), 0x51, ...pushBytes(redeem));
  return { transaction: tx, sourceOutputs: [source] };
}

describe('TestDelphiFeed covenant (BCH 2026 VM)', () => {
  const validComm = encodeCommitment({ timestamp: T0, feeWord: 100, sequence: 1, priceCents: 20_000 });

  it('use() passes at exact fee and checks every guard', () => {
    const ok = makeFeedUseSpend(1_000n, 11_000n, validComm);
    expect(verify(ok)).toBe(true);
    expect(runInput(ok, feedArtifact, 0)).toBe('ok');

    const shortFee = makeFeedUseSpend(1_000n, 10_999n, validComm);
    expect(verify(shortFee)).not.toBe(true);
    // CashScript leaves the final require of use() on the stack without OP_VERIFY, so testing.ts falls back to the last message in the artifact.
    expect(runInput(shortFee, feedArtifact, 0)).not.toBe('ok');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { noToken: true }), feedArtifact, 0)).toBe('not a mutable NFT');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { inCap: 'none' }), feedArtifact, 0)).toBe('not a mutable NFT');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { inCap: 'minting' }), feedArtifact, 0)).toBe('not mutable capability');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm.slice(0, 25)), feedArtifact, 0)).toBe('commitment length');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, Uint8Array.of(...validComm, 0)), feedArtifact, 0)).toBe('commitment length');
    const disabled = encodeCommitment({ timestamp: T0, feeWord: 100, sequence: 1, priceCents: 0 });
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, disabled), feedArtifact, 0)).toBe('feed disabled');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { outLocking: binToHex(attacker.lockingBytecode) }), feedArtifact, 0)).toBe('feed script');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { outCategory: '99'.repeat(32) }), feedArtifact, 0)).toBe('feed category');
    const mutated = encodeCommitment({ timestamp: T0, feeWord: 100, sequence: 2, priceCents: 20_000 });
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { outCommitment: mutated }), feedArtifact, 0)).toBe('feed commitment');
    expect(runInput(makeFeedUseSpend(1_000n, 11_000n, validComm, { inAmount: 5n, outAmount: 4n }), feedArtifact, 0)).toBe('feed token amount');
  });

  it('update() sweeps fees, enforces sequence, bounds feeWord, and rejects bad inputs', () => {
    const next = encodeCommitment({ timestamp: T0 + 60, feeWord: 500, sequence: 2, priceCents: 20_500 });
    const ok = makeFeedUpdateSpend(validComm, next, 1_000n, 50_000n);
    expect(verify(ok)).toBe(true);

    expect(runInput(makeFeedUpdateSpend(validComm, next, 999n), feedArtifact, 0)).toBe('feed value');
    expect(runInput(makeFeedUpdateSpend(validComm, next, 1_000n, 50_000n, attacker.priv), feedArtifact, 0)).toBe('publisher signature');
    expect(runInput(makeFeedUpdateSpend(validComm, encodeCommitment({ timestamp: T0 + 60, sequence: 1, priceCents: 20_500 })), feedArtifact, 0)).toBe('sequence must increase');
    expect(runInput(makeFeedUpdateSpend(validComm, encodeCommitment({ timestamp: 0, sequence: 2, priceCents: 20_500 })), feedArtifact, 0)).toBe('timestamp must be positive');
    expect(runInput(makeFeedUpdateSpend(validComm, encodeCommitment({ timestamp: T0 + 60, feeWord: 501, sequence: 2, priceCents: 20_500 })), feedArtifact, 0)).toBe('fee word too high');
    expect(runInput(makeFeedUpdateSpend(validComm, encodeCommitment({ timestamp: T0 + 60, sequence: 2, priceCents: 0 })), feedArtifact, 0)).toBe('price must be positive');
    expect(runInput(makeFeedUpdateSpend(validComm, next.slice(0, 25)), feedArtifact, 0)).toBe('next commitment length');
    expect(runInput(makeFeedUpdateSpend(validComm, next, 1_000n, 25_000n, publisher.priv, validComm), feedArtifact, 0)).toBe('feed commitment');
    expect(runInput(makeFeedUpdateSpend(validComm, next, 1_000n, 25_000n, publisher.priv, next, binToHex(attacker.lockingBytecode)), feedArtifact, 0)).toBe('feed script');
    expect(runInput(makeFeedUpdateSpend(validComm, next, 1_000n, 25_000n, publisher.priv, next, feedInfo.lockingBytecode, '88'.repeat(32)), feedArtifact, 0)).toBe('feed category');
  });
});

describe('DelphiHedge covenant (BCH 2026 VM)', () => {
  const c1 = makeContract(10, 7_200, true);
  const c2 = makeContract(12, 7_200, true);
  const c3 = makeContract(15, 7_200, true);
  const M = c1.maturityTimestamp;

  const coinOf = (c: DelphiContract, txid: string): Holding => ({
    txid: txid.repeat(32),
    vout: 0,
    satoshis: c.requiredContractSatoshis,
  });

  function settleSpend(
    contracts: DelphiContract[],
    snapshot: ReturnType<typeof feedSnapshot>,
    medianTimePast: number,
    options?: { feedSats?: string; feeCoins?: OwnedCoin[] },
  ): Spend {
    const built = core('delphiBuildSettlement', {
      network: 'chipnet',
      feedConfig: { category: CATEGORY, publisherPubkey: publisher.publicKey },
      feed: {
        txid: '22'.repeat(32),
        vout: 0,
        satoshis: options?.feedSats ?? '1000',
        tokenAmount: '0',
        commitment: snapshot,
      },
      items: contracts.map((contract, i) => ({ contract, coin: coinOf(contract, (0x30 + i).toString(16)) })),
      medianTimePast,
      feeCoins: options?.feeCoins ?? [],
      keeperAddress: helper.address,
      prompt: 'settle',
    });
    if (built.needsSignature) {
      const req = parseExtendedJson(built.request) as { transaction: string; sourceOutputs: Output[] };
      const tx = decodeTransactionCommon(hexToBin(req.transaction)) as TransactionCommon;
      for (const [idx] of built.signers) {
        const sig = signInput(tx, req.sourceOutputs, idx, helper.priv, helper.lockingBytecode);
        tx.inputs[idx].unlockingBytecode = Uint8Array.of(...pushBytes(sig), ...pushBytes(helper.pub));
      }
      return { transaction: tx, sourceOutputs: req.sourceOutputs };
    }
    const sources: Output[] = [
      feedOutput(BigInt(options?.feedSats ?? '1000'), encodeCommitment(snapshot)),
      ...contracts.map((c) => ({ lockingBytecode: contractLocking(c), valueSatoshis: BigInt(c.requiredContractSatoshis) })),
    ];
    return parseSpend(built.txHex, sources);
  }

  it('enforces exact maturity window, outage fallback, and liquidation boundaries', () => {
    const atM = settleSpend([c1], feedSnapshot({ timestamp: M, sequence: 2, priceCents: 20_000 }), M - 10);
    expect(verify(atM)).toBe(true);

    const atWindowEnd = settleSpend([c1], feedSnapshot({ timestamp: M + HOUR, sequence: 2, priceCents: 20_000 }), M + HOUR - 10);
    expect(verify(atWindowEnd)).toBe(true);

    // M - 1 fails
    const early = structuredClone(atM);
    const commEarly = encodeCommitment({ timestamp: M - 1, sequence: 2, priceCents: 20_000 });
    early.sourceOutputs[0] = feedOutput(1_000n, commEarly);
    early.transaction.outputs[0] = feedOutput(11_000n, commEarly);
    expect(runInput(early, hedgeArtifact, 1)).toBe('before maturity');

    // M + 3601 requires MTP > M + 21600 per BIP113; locktime 0 or M + 21599 fails.
    expect(() =>
      settleSpend([c1], feedSnapshot({ timestamp: M + HOUR + 1, sequence: 2, priceCents: 20_000 }), M + FALLBACK),
    ).toThrow(/MTP > /);
    const pastWindow = settleSpend([c1], feedSnapshot({ timestamp: M + HOUR + 1, sequence: 2, priceCents: 20_000 }), M + FALLBACK + 1);
    expect(verify(pastWindow)).toBe(true);
    const noLock = structuredClone(pastWindow);
    noLock.transaction.locktime = 0;
    expect(runInput(noLock, hedgeArtifact, 1)).toBe('maturity window passed');
    const shortLock = structuredClone(pastWindow);
    shortLock.transaction.locktime = M + FALLBACK - 1;
    expect(runInput(shortLock, hedgeArtifact, 1)).toBe('maturity window passed');
    const finalSeq = structuredClone(pastWindow);
    finalSeq.transaction.inputs[1].sequenceNumber = 0xffffffff;
    expect(verify(finalSeq)).not.toBe(true);

    // Liquidations at low and high bounds pass immediately; start - 1 fails.
    const liqLow = settleSpend([c1], feedSnapshot({ timestamp: T0, sequence: 2, priceCents: c1.lowLiquidationPrice }), T0);
    expect(verify(liqLow)).toBe(true);
    const liqHigh = settleSpend([c1], feedSnapshot({ timestamp: T0, sequence: 2, priceCents: c1.highLiquidationPrice }), T0);
    expect(verify(liqHigh)).toBe(true);
    const beforeStart = structuredClone(liqLow);
    const commBeforeStart = encodeCommitment({ timestamp: T0 - 1, sequence: 2, priceCents: c1.lowLiquidationPrice });
    beforeStart.sourceOutputs[0] = feedOutput(1_000n, commBeforeStart);
    beforeStart.transaction.outputs[0] = feedOutput(11_000n, commBeforeStart);
    expect(runInput(beforeStart, hedgeArtifact, 1)).toBe('price before start');

    // Price inside bounds before maturity fails.
    const inside = structuredClone(liqLow);
    const commInside = encodeCommitment({ timestamp: T0, sequence: 2, priceCents: c1.lowLiquidationPrice + 1 });
    inside.sourceOutputs[0] = feedOutput(1_000n, commInside);
    inside.transaction.outputs[0] = feedOutput(11_000n, commInside);
    expect(runInput(inside, hedgeArtifact, 1)).toBe('before maturity');
  });

  it('batches 3 contracts in one tx and supports fee top-ups', () => {
    const batch = settleSpend([c1, c2, c3], feedSnapshot({ timestamp: M, sequence: 3, priceCents: 21_000 }), M);
    expect(batch.transaction.inputs.length).toBe(4);
    expect(batch.transaction.outputs.length).toBe(8);
    expect(verify(batch)).toBe(true);

    const hiked = settleSpend([c1], feedSnapshot({ timestamp: M, feeWord: 200, sequence: 4, priceCents: 20_000 }), M, {
      feeCoins: [{ txid: '66'.repeat(32), vout: 0, satoshis: '50000', publicKey: helper.publicKey }],
    });
    expect(hiked.transaction.inputs.length).toBe(3);
    expect(verify(hiked)).toBe(true);
  });

  it('rejects index, token, oracle, and payout tampering individually', () => {
    const base = settleSpend([c1], feedSnapshot({ timestamp: M, sequence: 2, priceCents: 20_000 }), M);

    const wrongIdx = structuredClone(base);
    [wrongIdx.transaction.inputs[0], wrongIdx.transaction.inputs[1]] = [wrongIdx.transaction.inputs[1], wrongIdx.transaction.inputs[0]];
    [wrongIdx.sourceOutputs[0], wrongIdx.sourceOutputs[1]] = [wrongIdx.sourceOutputs[1], wrongIdx.sourceOutputs[0]];
    expect(runInput(wrongIdx, hedgeArtifact, 0)).toBe('contract input index');

    const withTok = structuredClone(base);
    withTok.sourceOutputs[1] = { ...withTok.sourceOutputs[1], token: { amount: 1n, category: hexToBin('77'.repeat(32)) } };
    expect(runInput(withTok, hedgeArtifact, 1)).toBe('contract carries a token');

    const wrongCat = structuredClone(base);
    wrongCat.sourceOutputs[0] = feedOutput(1_000n, encodeCommitment({ timestamp: M, sequence: 2, priceCents: 20_000 }), 'mutable', '88'.repeat(32));
    expect(runInput(wrongCat, hedgeArtifact, 1)).toBe('oracle category');

    const immut = structuredClone(base);
    immut.sourceOutputs[0] = feedOutput(1_000n, encodeCommitment({ timestamp: M, sequence: 2, priceCents: 20_000 }), 'none');
    expect(runInput(immut, hedgeArtifact, 1)).toBe('oracle category');

    const wrongOracleScript = structuredClone(base);
    wrongOracleScript.sourceOutputs[0] = feedOutput(1_000n, encodeCommitment({ timestamp: M, sequence: 2, priceCents: 20_000 }), 'mutable', CATEGORY, binToHex(attacker.lockingBytecode));
    expect(runInput(wrongOracleScript, hedgeArtifact, 1)).toBe('oracle script');

    const zeroPrice = structuredClone(base);
    zeroPrice.sourceOutputs[0] = feedOutput(1_000n, encodeCommitment({ timestamp: M, sequence: 2, priceCents: 0 }));
    expect(runInput(zeroPrice, hedgeArtifact, 1)).toBe('oracle price zero');

    const shortMinus1 = structuredClone(base);
    shortMinus1.transaction.outputs[2] = { ...shortMinus1.transaction.outputs[2], valueSatoshis: shortMinus1.transaction.outputs[2].valueSatoshis - 1n };
    expect(runInput(shortMinus1, hedgeArtifact, 1)).toBe('short value');

    const shortScript = structuredClone(base);
    shortScript.transaction.outputs[2] = { ...shortScript.transaction.outputs[2], lockingBytecode: attacker.lockingBytecode };
    expect(runInput(shortScript, hedgeArtifact, 1)).toBe('short script');

    const shortTok = structuredClone(base);
    shortTok.transaction.outputs[2] = { ...shortTok.transaction.outputs[2], token: { amount: 1n, category: hexToBin('77'.repeat(32)) } };
    expect(runInput(shortTok, hedgeArtifact, 1)).toBe('short token');

    const longMinus1 = structuredClone(base);
    longMinus1.transaction.outputs[3] = { ...longMinus1.transaction.outputs[3], valueSatoshis: longMinus1.transaction.outputs[3].valueSatoshis - 1n };
    expect(runInput(longMinus1, hedgeArtifact, 1)).toBe('long value');

    const longScript = structuredClone(base);
    longScript.transaction.outputs[3] = { ...longScript.transaction.outputs[3], lockingBytecode: attacker.lockingBytecode };
    expect(runInput(longScript, hedgeArtifact, 1)).toBe('long script');

    const longTok = structuredClone(base);
    longTok.transaction.outputs[3] = { ...longTok.transaction.outputs[3], token: { amount: 1n, category: hexToBin('77'.repeat(32)) } };
    expect(runInput(longTok, hedgeArtifact, 1)).toBe('long token');
  });

  it('coexists cleanly in one tx alongside an OptnOption exercise (inputs[2] -> outputs[4])', () => {
    const base = settleSpend([c1], feedSnapshot({ timestamp: M, sequence: 2, priceCents: 20_000 }), M);
    const optTerms = {
      writerPubkey: longParty.publicKey,
      premiumSatoshis: '1000',
      offerEnd: T0 + 3600,
      expiry: T0 + 86_400,
      strike: { satoshis: '10000' },
    };
    const optDraft = core('offerOption', {
      terms: optTerms,
      collateral: { satoshis: '2000', token: { category: 'aa'.repeat(32), amount: '500' } },
      lots: 1,
      wallet: [
        { txid: 'c1'.repeat(32), vout: 0, satoshis: '100000', publicKey: longParty.publicKey },
        { txid: 'c2'.repeat(32), vout: 0, satoshis: '2000', token: { category: 'aa'.repeat(32), amount: '500' }, publicKey: longParty.publicKey },
      ],
      prompt: 'offer',
    });
    const taken = core('takeOptions', {
      offers: [
        {
          terms: optTerms,
          coin: { txid: 'c3'.repeat(32), vout: 0, satoshis: '2000', token: { category: 'aa'.repeat(32), amount: '500' } },
        },
      ],
      wallet: [{ txid: 'c4'.repeat(32), vout: 0, satoshis: '100000', publicKey: shortParty.publicKey }],
      prompt: 'take',
    });
    expect(optDraft.request.length).toBeGreaterThan(0);
    const takeReq = parseExtendedJson(taken.request) as { transaction: string };
    const takeTx = decodeTransactionCommon(hexToBin(takeReq.transaction)) as TransactionCommon;
    const optLock = takeTx.outputs[0].lockingBytecode;
    const optEx = core('exerciseOptions', {
      options: [
        {
          terms: optTerms,
          coin: { txid: 'c5'.repeat(32), vout: 0, satoshis: '2000', token: { category: 'aa'.repeat(32), amount: '500' } },
        },
      ],
      holder: shortParty.publicKey,
      wallet: [{ txid: 'c6'.repeat(32), vout: 0, satoshis: '50000', publicKey: shortParty.publicKey }],
      prompt: 'exercise',
    });
    const exReq = parseExtendedJson(optEx.request) as { transaction: string; sourceOutputs: Array<Output & { contract?: { redeemScript: Uint8Array } }> };
    const exTx = decodeTransactionCommon(hexToBin(exReq.transaction)) as TransactionCommon;

    const combinedTx: TransactionCommon = {
      version: 2,
      inputs: [
        ...base.transaction.inputs,
        exTx.inputs[0],
        { outpointTransactionHash: hexToBin('c7'.repeat(32)), outpointIndex: 0, sequenceNumber: 0xffffffff, unlockingBytecode: new Uint8Array() },
      ],
      outputs: [
        ...base.transaction.outputs,
        { lockingBytecode: longParty.lockingBytecode, valueSatoshis: 10_000n },
        { lockingBytecode: shortParty.lockingBytecode, valueSatoshis: 2_000n, token: { amount: 500n, category: hexToBin('aa'.repeat(32)) } },
      ],
      locktime: 0,
    };
    const combinedSources: Output[] = [
      ...base.sourceOutputs,
      { lockingBytecode: optLock, valueSatoshis: 2_000n, token: { amount: 500n, category: hexToBin('aa'.repeat(32)) } },
      { lockingBytecode: shortParty.lockingBytecode, valueSatoshis: 20_000n },
    ];
    const optRedeem = exReq.sourceOutputs[0].contract!.redeemScript;
    const holderSig = signInput(combinedTx, combinedSources, 2, shortParty.priv, optRedeem);
    combinedTx.inputs[2].unlockingBytecode = Uint8Array.of(...pushBytes(holderSig), 0x52, ...pushBytes(optRedeem));
    const strikeSig = signInput(combinedTx, combinedSources, 3, shortParty.priv, shortParty.lockingBytecode);
    combinedTx.inputs[3].unlockingBytecode = Uint8Array.of(...pushBytes(strikeSig), ...pushBytes(shortParty.pub));
    expect(runInput({ transaction: combinedTx, sourceOutputs: combinedSources }, optionArtifact, 2)).toBe('ok');
    expect(verify({ transaction: combinedTx, sourceOutputs: combinedSources })).toBe(true);
  });

  it('mutualRedeem() succeeds with both keys and rejects disabled or wrong keys', () => {
    const close = (contract: DelphiContract, sPriv = shortParty.priv, lPriv = longParty.priv) => {
      const built = core('delphiBuildMutualClose', {
        network: 'chipnet',
        contract,
        coin: coinOf(contract, 'dd'),
        shortSats: '40000',
        longSats: String(BigInt(contract.requiredContractSatoshis) - 41_000n),
        prompt: 'close',
      });
      const req = parseExtendedJson(built.request) as { transaction: string; sourceOutputs: Array<Output & { contract: { redeemScript: Uint8Array } }> };
      const tx = decodeTransactionCommon(hexToBin(req.transaction)) as TransactionCommon;
      const redeem = req.sourceOutputs[0].contract.redeemScript;
      const sSig = signInput(tx, req.sourceOutputs, 0, sPriv, redeem);
      const lSig = signInput(tx, req.sourceOutputs, 0, lPriv, redeem);
      tx.inputs[0].unlockingBytecode = Uint8Array.of(...pushBytes(lSig), ...pushBytes(sSig), 0x00, ...pushBytes(redeem));
      return { transaction: tx, sourceOutputs: req.sourceOutputs };
    };
    const ok = close(c1);
    expect(verify(ok)).toBe(true);
    expect(runInput(close(c1, attacker.priv, longParty.priv), hedgeArtifact, 0)).toBe('short signature');
    expect(runInput(close(c1, shortParty.priv, attacker.priv), hedgeArtifact, 0)).toBe('long signature');
    expect(() =>
      core('delphiBuildMutualClose', {
        network: 'chipnet',
        contract: makeContract(10, 7_200, false),
        coin: coinOf(c1, 'de'),
        shortSats: '40000',
        longSats: '40000',
        prompt: 'close',
      }),
    ).toThrow(/disabled/);
  });

  it('WASM refuses mainnet for Delphi calls', () => {
    expect(() => core('delphiFeedInfo', { network: 'mainnet', category: CATEGORY, publisherPubkey: publisher.publicKey })).toThrow(/chipnet only/);
  });
});
