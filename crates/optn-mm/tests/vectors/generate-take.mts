// Regenerates take.json, series.json and schnorr.json. take.json: takes of on-chain offers built by the code the server runs, so the Rust bot's own
// check and signature are held to it. Every signed transaction is verified in the 2026 VM. Test keys only.
// series.json: the terms of every series, so the bot's own table stays in step.
// schnorr.json: signatures and what libauth says of them. Half use a nonce point that BCH Schnorr forbids.
//   npm --workspace @optn-hedge/shared run build
//   node --import tsx crates/optn-mm/tests/vectors/generate-take.mts
import fs from 'node:fs';
import {
  binToHex,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  numberToBinInt32LE,
  secp256k1,
  sha256,
} from '@bitauth/libauth';
import { createVirtualMachineBch2026 } from 'libauth-vm';
import {
  ORACLE_CATALOG,
  buildFillTransaction,
  buildOfferTerms,
  listSeriesIds,
  offerShapeForSeries,
  p2pkhLockingBytecode,
  parseSeriesId,
  requiredOfferSatoshis,
  type ContractSide,
  type FillLeg,
} from '../../../../packages/shared/src/index.ts';

const key = (byte: string) => {
  const secret = hexToBin(byte.repeat(32));
  const pubkey = secp256k1.derivePublicKeyCompressed(secret) as Uint8Array;
  return { secret, pubkey, pubkeyHex: binToHex(pubkey), pkh: hash160(pubkey) };
};
const bot = key('11'); // the bot key of vectors.json
const maker = key('22');
const oracle = key('33');

const startTimestamp = 1_800_000_060;
const message = flattenBinArray([startTimestamp, 500, 500, 41_234].map((n) => numberToBinInt32LE(n)));
const start = {
  messageHex: binToHex(message),
  signatureHex: binToHex(secp256k1.signMessageHashSchnorr(oracle.secret, sha256.hash(message)) as Uint8Array),
};
const vm = createVirtualMachineBch2026(true);

function take(seriesId: string, side: ContractSide, offered: number, lots: number, limitPremiumBps: number) {
  const shape = offerShapeForSeries(parseSeriesId(seriesId), {
    publicKey: oracle.pubkeyHex,
    attestationScaling: 100,
  });
  const terms = buildOfferTerms({
    shape,
    side,
    ownerPubkey: maker.pubkeyHex,
    lots: offered,
    limitPremiumBps,
    referencePrice: 41_000,
    priceRangeBps: 300,
    nowSeconds: startTimestamp - 60,
    validForSeconds: 3_600,
    feeBps: 30,
  });
  const offerCoin = { txid: 'aa'.repeat(32), vout: 1, satoshis: requiredOfferSatoshis(terms) };
  const coin = { txid: 'bb'.repeat(32), vout: 3, satoshis: 900_000_000n };
  const offerLeg: FillLeg = { kind: 'offer', terms, coin: offerCoin };
  const botLeg: FillLeg = {
    kind: 'coins',
    party: { pubkey: bot.pubkeyHex, publicKeyHash: bot.pkh },
    coins: [{ ...coin, lockingBytecode: p2pkhLockingBytecode(bot.pkh) }],
    changeLockingBytecode: p2pkhLockingBytecode(bot.pkh),
  };
  const plan = buildFillTransaction({
    shape,
    short: side === 'short' ? offerLeg : botLeg,
    long: side === 'short' ? botLeg : offerLeg,
    start,
    lots,
    premiumBps: limitPremiumBps,
    feeOutputs: [{ lockingBytecode: p2pkhLockingBytecode(new Uint8Array(20).fill(9)), valueSatoshis: 3_000n }],
  });
  const index = side === 'short' ? 1 : 0;
  const digest = hash256(
    generateSigningSerializationBCH(
      { inputIndex: index, sourceOutputs: plan.sourceOutputs, transaction: plan.transaction },
      { coveredBytecode: p2pkhLockingBytecode(bot.pkh), signingSerializationType: Uint8Array.of(0x41) },
    ),
  );
  const der = secp256k1.signMessageHashDER(bot.secret, digest) as Uint8Array;
  const unlockingBytecode = Uint8Array.from([der.length + 1, ...der, 0x41, 33, ...bot.pubkey]);
  const signed = {
    ...plan.transaction,
    inputs: plan.transaction.inputs.map((input, i) => (i === index ? { ...input, unlockingBytecode } : input)),
  };
  const verdict = vm.verify({ transaction: signed, sourceOutputs: plan.sourceOutputs });
  if (verdict !== true) throw new Error(`${seriesId} ${side}: ${verdict}`);
  return {
    offer: { id: 'aa:1', seriesId, terms, status: 'open', txid: offerCoin.txid, vout: offerCoin.vout },
    lots,
    coin: { txid: coin.txid, vout: coin.vout, satoshis: coin.satoshis.toString() },
    unsignedTxHex: binToHex(encodeTransaction(plan.transaction)),
    signedTxHex: binToHex(encodeTransaction(signed)),
    paysSatoshis: (side === 'short' ? plan.longPays : plan.shortPays).toString(),
  };
}

const vectors = [
  take('USD-HEDGE-7D', 'short', 10, 4, 15),
  take('USD-HEDGE-7D', 'long', 10, 10, 15),
  take('USD-LONG_4X-1D', 'short', 3, 3, -20),
  take('USD-SHORT_2X-30D', 'long', 100, 25, -7),
  take('USD-LONG_2X-90D', 'long', 1, 1, 0),
];
fs.writeFileSync(new URL('./take.json', import.meta.url), `${JSON.stringify(vectors, null, 2)}\n`);

const series = ORACLE_CATALOG.flatMap((entry) =>
  listSeriesIds([entry.unitCode]).map((id) => ({
    id,
    terms: buildOfferTerms({
      shape: offerShapeForSeries(parseSeriesId(id), entry),
      side: 'short',
      ownerPubkey: maker.pubkeyHex,
      lots: 1,
      limitPremiumBps: 0,
      referencePrice: 41_000,
      priceRangeBps: 300,
      nowSeconds: startTimestamp,
      validForSeconds: 3_600,
      feeBps: 30,
    }),
  })),
);
fs.writeFileSync(new URL('./series.json', import.meta.url), `${JSON.stringify(series)}\n`);

const bytes = (value: Uint8Array | string): Uint8Array => {
  if (typeof value === 'string') throw new Error(value);
  return value;
};
const schnorr = Array.from({ length: 24 }, (_, i) => {
  const secret = sha256.hash(Uint8Array.of(1, i));
  const nonce = sha256.hash(Uint8Array.of(2, i));
  const digest = sha256.hash(Uint8Array.of(3, i));
  const publicKey = bytes(secp256k1.derivePublicKeyCompressed(secret));
  const r = bytes(secp256k1.derivePublicKeyCompressed(nonce)).slice(1);
  const challenge = sha256.hash(flattenBinArray([r, publicKey, digest]));
  // s = nonce + challenge * secret, without negating the nonce when its point has the wrong y.
  const s = bytes(secp256k1.addTweakPrivateKey(bytes(secp256k1.mulTweakPrivateKey(secret, challenge)), nonce));
  const signature = flattenBinArray([r, s]);
  return {
    publicKeyHex: binToHex(publicKey),
    digestHex: binToHex(digest),
    signatureHex: binToHex(signature),
    valid: secp256k1.verifySignatureSchnorr(signature, publicKey, digest),
  };
});
fs.writeFileSync(new URL('./schnorr.json', import.meta.url), `${JSON.stringify(schnorr, null, 2)}\n`);
console.log(`wrote take.json (${vectors.length} takes) and series.json (${series.length} series)`);
