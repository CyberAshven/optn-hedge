import fs from 'node:fs';
import { binToHex, encodeTransaction, hash160, hexToBin, secp256k1, sha256 } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import * as shared from '../index.js';

/**
 * The page and the Rust core (`crates/optn-core`) have to agree to the byte, so both are
 * tested against the same files: `typescript.json` and what the vendored AnyHedge library
 * made of 300 random contracts, `anyhedge.json`.
 */
const read = (name: string) =>
  JSON.parse(
    fs.readFileSync(new URL(`../../../../crates/optn-core/tests/vectors/${name}.json`, import.meta.url), 'utf8'),
  );
const vectors = read('typescript');

const plain = (value: unknown): unknown =>
  JSON.parse(JSON.stringify(value, (_, v) => (typeof v === 'bigint' ? v.toString() : v)));

const key = (byte: number) => {
  const pubkey = secp256k1.derivePublicKeyCompressed(new Uint8Array(32).fill(byte)) as Uint8Array;
  const pkh = hash160(pubkey);
  const locking = shared.p2pkhLockingBytecode(pkh);
  return { pubkeyHex: binToHex(pubkey), pkh, locking, address: shared.lockingBytecodeToAddress(locking, 'bitcoincash') };
};
const [oracle, short, long, maker, taker] = [1, 2, 3, 5, 6].map(key);
const START = 1_800_000_000;
const coin = (owner: ReturnType<typeof key>, byte: string, vout: number, satoshis: bigint) => ({
  txid: byte.repeat(32),
  vout,
  satoshis,
  lockingBytecode: owner.locking,
});

describe('the page computes what the Rust core computes', () => {
  it('for 300 random contracts of the AnyHedge library', () => {
    const { keys, contracts } = read('anyhedge');
    const party = (pubkey: string) => ({ pubkey, publicKeyHash: hash160(hexToBin(pubkey)) });
    expect(contracts).toHaveLength(300);
    for (const contract of contracts) {
      const { startPrice, lots, durationInSeconds, startTimestamp } = contract;
      const amounts = shared.hedgeAmounts({ ...contract, nominalUnitsPerLot: 1_000 }, BigInt(startPrice), lots);
      const script = shared.hedgeRedeemScript({
        terms: { oraclePublicKey: keys.oraclePublicKey, durationInSeconds },
        amounts,
        startTimestamp,
        short: party(keys.shortPublicKey),
        long: party(keys.longPublicKey),
      });
      const ours = {
        ...contract,
        shortInput: Number(amounts.shortInput),
        longInput: Number(amounts.longInput),
        payoutSats: Number(amounts.payoutSats),
        minerCost: Number(shared.hedgePayoutMinerFee(script)),
        address: shared.lockingBytecodeToAddress(shared.p2sh32LockingBytecode(script), 'bitcoincash'),
      };
      expect(ours).toEqual(contract);
    }
  });

  it.each(vectors.offers.map((offer: Record<string, unknown>) => [offer.seriesId, offer]))(
    'for an offer in %s',
    (seriesId, offer) => {
      const { request, terms, fill } = offer;
      const shape = shared.offerShapeForSeries(shared.parseSeriesId(seriesId), {
        ...shared.ORACLE_CATALOG[0],
        publicKey: oracle.pubkeyHex,
      });
      expect(shared.buildOfferTerms({ ...request, shape, ownerPubkey: maker.pubkeyHex })).toEqual(terms);
      expect(shared.offerFeeBpsForShape(shape, { bps: 0n, feeMultiplier: 1.5 })).toBe(request.feeBps);
      expect(shared.maxOfferWindowSeconds(shape, terms.side)).toBe(offer.maxWindowSeconds);
      expect(binToHex(shared.offerRedeemScript(terms))).toBe(offer.redeemScriptHex);
      expect(shared.lockingBytecodeToAddress(shared.offerLockingBytecode(terms), 'bchtest')).toBe(offer.address);
      expect(binToHex(shared.encodeOfferAnnouncement(terms))).toBe(offer.announcementHex);

      const funding = shared.buildOfferFundingTransaction({
        terms,
        coins: [coin(maker, '0b', 2, shared.requiredOfferSatoshis(terms)), coin(maker, '0c', 0, 5_000n)],
        changeLockingBytecode: maker.locking,
      });
      const hex = (transaction: Parameters<typeof encodeTransaction>[0]) => binToHex(encodeTransaction(transaction));
      expect(Number(funding.satoshis)).toBe(offer.satoshis);
      expect(hex(funding.transaction)).toBe(offer.fundingHex);
      const offerCoin = { txid: '07'.repeat(32), vout: 0, satoshis: funding.satoshis };
      expect(hex(shared.buildOfferCancelTransaction({ terms, coin: offerCoin }).transaction)).toBe(offer.cancelHex);
      expect(hex(shared.buildOfferRefundTransaction({ terms, coin: offerCoin }).transaction)).toBe(offer.refundHex);

      const legs = {
        offer: { kind: 'offer', terms, coin: offerCoin } as shared.FillLeg,
        taker: {
          kind: 'coins',
          party: { pubkey: taker.pubkeyHex, publicKeyHash: taker.pkh },
          coins: [coin(taker, '0d', 1, 2_000_000_000n)],
          changeLockingBytecode: taker.locking,
        } as shared.FillLeg,
      };
      const plan = shared.buildFillTransaction({
        shape: terms,
        short: terms.side === 'short' ? legs.offer : legs.taker,
        long: terms.side === 'short' ? legs.taker : legs.offer,
        start: fill.start,
        lots: fill.lots,
        premiumBps: terms.limitPremiumBps,
        feeOutputs: [{ lockingBytecode: key(8).locking, valueSatoshis: 1_500n }],
      });
      expect(binToHex(plan.hedgeScript)).toBe(fill.hedgeScriptHex);
      expect(hex(plan.transaction)).toBe(fill.transactionHex);
      expect([Number(plan.shortPays), Number(plan.longPays)]).toEqual([fill.shortPays, fill.longPays]);
      expect(Number(shared.takeCostLimit(terms, 41_100n, fill.lots))).toBe(offer.takeCostLimit);
    },
  );

  it('for the economy of a contract and leverage', () => {
    for (const { request, economy, curve } of vectors.economies) {
      const ours = shared.computeContractEconomyFromCollateral({
        ...request,
        lowLiquidationPriceMultiplier: request.low,
        highLiquidationPriceMultiplier: request.high,
      });
      expect(plain(ours)).toEqual(economy);
      expect(plain(shared.generatePayoutCurve({ ...ours, attestationScaling: 100 }))).toEqual(curve);
    }
    for (const { x, protection, long: low, short: high } of vectors.leverage) {
      expect(shared.protectionToLowMultiplier(x)).toBe(protection);
      expect(shared.longLeverageToLowMultiplier(x)).toBe(low);
      expect(shared.shortLeverageToHighMultiplier(x)).toBe(high);
    }
  });

  it('for signing, the oracles and the series', () => {
    const digest = sha256.hash(new Uint8Array([1, 2, 3]));
    const proof = shared.buildProofTransaction({
      coins: [coin(short, '09', 1, 700n), coin(short, '09', 0, 546n)],
      digest,
      changeLockingBytecode: short.locking,
    });
    expect(binToHex(encodeTransaction(proof.transaction))).toBe(vectors.proof.transactionHex);
    const outpoints = ['aa:0', 'bb:12'];
    const inputs = { contractAddress: long.address, side: 'long' as const, outpoints, changeAddress: short.address };
    expect(binToHex(shared.fundingInputsSigningDigest(inputs))).toBe(vectors.fundingInputsDigestHex);
    expect(plain(shared.ORACLE_CATALOG)).toEqual(vectors.oracles);
    expect(shared.listSeriesIds(['USD', 'EUR'])).toEqual(vectors.seriesIds);
  });
});
