// Regenerates typescript.json: what the TypeScript code and the vendored AnyHedge
// library compute for the same inputs, so the Rust core is held to them.
// Every settlement and offer transaction here was built by code that ran on
// chipnet. Test keys only.
//   npm --workspace @optn-hedge/shared run build
//   node --import tsx crates/optn-core/tests/vectors/generate.mts
import fs from 'node:fs';
import {
  binToHex,
  encodeTransaction,
  flattenBinArray,
  hash160,
  hexToBin,
  numberToBinInt32LE,
  secp256k1,
  sha256,
} from '@bitauth/libauth';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import * as shared from '@optn-hedge/shared';
import { CapturingNetworkProvider, TEST_FEE_CONFIG } from '../../../../apps/server/src/__tests__/fixtures.ts';
import { AnyHedgeService, type CompileP2PContractParams } from '../../../../apps/server/src/services/anyhedgeService.ts';
import { planFunding, toWalletConnectJson } from '../../../../apps/server/src/services/fundingCoordinator.ts';
import { planMutualClose } from '../../../../apps/server/src/services/mutualClose.ts';
import { scanForSettlement, toSignedPriceMessage } from '../../../../apps/server/src/services/settlementScanner.ts';

Date.now = () => 1_800_000_000_123;
const START = 1_800_000_000;
const DAY = 86_400;

const key = (byte: number) => {
  const secret = new Uint8Array(32).fill(byte);
  const pubkey = secp256k1.derivePublicKeyCompressed(secret) as Uint8Array;
  const pkh = hash160(pubkey);
  const locking = shared.p2pkhLockingBytecode(pkh);
  return { secret, pubkeyHex: binToHex(pubkey), pkh, locking, address: shared.lockingBytecodeToAddress(locking, 'bitcoincash') };
};
const oracle = key(1);
const short = key(2);
const long = key(3);

function price(timestamp: number, sequence: number, value: number) {
  const message = flattenBinArray([timestamp, sequence, sequence, value].map((n) => numberToBinInt32LE(n)));
  const signature = secp256k1.signMessageHashSchnorr(oracle.secret, sha256.hash(message)) as Uint8Array;
  return { messageHex: binToHex(message), signatureHex: binToHex(signature) };
}

const plain = (value: unknown): unknown =>
  JSON.parse(
    JSON.stringify(value, (_, v) => (typeof v === 'bigint' ? v.toString() : v instanceof Uint8Array ? binToHex(v) : v)),
  );

const FEES: Record<string, shared.OptnHedgeFeeConfig> = {
  none: { ...TEST_FEE_CONFIG, recipients: [] },
  schedule: TEST_FEE_CONFIG,
  double: { ...TEST_FEE_CONFIG, feeMultiplier: 2 },
  flat: { ...TEST_FEE_CONFIG, bps: 25n },
  capped: { ...TEST_FEE_CONFIG, maxUsd: 1.5 },
};

interface Case {
  name: string;
  fees: keyof typeof FEES;
  mode: shared.ContractMode;
  makerSide: shared.ContractSide;
  low: number;
  high: number;
  units: number;
  startPrice: number;
  duration: number;
  premiumBps: number;
  premium?: number;
  /** Price that liquidates, and the price at maturity. */
  liquidates: number;
  matures: number;
}
const CASES: Case[] = [
  { name: 'hedge, a day, no premium', fees: 'schedule', mode: 'hedge', makerSide: 'short', low: 0.5, high: 10, units: 10_000, startPrice: 17_669, duration: DAY, premiumBps: 0, liquidates: 8_835, matures: 17_001 },
  { name: 'long 4x, a month, short pays', fees: 'double', mode: 'long', makerSide: 'long', low: 0.75, high: 10, units: 33_000, startPrice: 41_237, duration: 30 * DAY, premiumBps: 35, liquidates: 30_928, matures: 55_555 },
  { name: 'short 2x, a week, long pays', fees: 'flat', mode: 'short', makerSide: 'long', low: 0.5, high: 2, units: 250_000, startPrice: 39_999, duration: 7 * DAY, premiumBps: -40, premium: -1_234_567, liquidates: 80_100, matures: 40_123 },
  { name: 'small, one fee output', fees: 'schedule', mode: 'hedge', makerSide: 'short', low: 0.871, high: 10, units: 1_500, startPrice: 20_011, duration: 7_200, premiumBps: 12, premium: 777, liquidates: 17_429, matures: 20_012 },
  { name: 'capped fee', fees: 'capped', mode: 'long', makerSide: 'short', low: 0.3333, high: 5.5, units: 1_234_567, startPrice: 31_415, duration: 90 * DAY, premiumBps: 1, liquidates: 400_000, matures: 10_472 },
  { name: 'no fee', fees: 'none', mode: 'long', makerSide: 'short', low: 0.5, high: 10, units: 1_000, startPrice: 17_669, duration: DAY, premiumBps: 0, premium: 0, liquidates: 176_690, matures: 9_000 },
];

const coin = (owner: ReturnType<typeof key>, byte: number, vout: number, satoshis: number) => ({
  txid: byte.toString(16).padStart(2, '0').repeat(32),
  vout,
  satoshis: BigInt(satoshis),
  lockingBytecodeHex: binToHex(owner.locking),
});

async function contractVector(c: Case) {
  const provider = new CapturingNetworkProvider();
  const service = new AnyHedgeService(FEES[c.fees], new AnyHedgeManager({ networkProvider: provider as never }));
  const start = price(START, 100, c.startPrice);
  const params: CompileP2PContractParams = {
    offerId: `vector:${c.name}`,
    oraclePublicKey: oracle.pubkeyHex,
    unitCode: 'USD',
    mode: c.mode,
    makerSide: c.makerSide,
    takerSide: c.makerSide === 'short' ? 'long' : 'short',
    shortPayoutAddress: short.address,
    longPayoutAddress: long.address,
    shortMutualRedeemPublicKey: short.pubkeyHex,
    longMutualRedeemPublicKey: long.pubkeyHex,
    enableMutualRedemption: true,
    nominalUnits: c.units,
    startingOracleMessage: start.messageHex,
    startingOracleSignature: start.signatureHex,
    startPrice: c.startPrice,
    attestationScaling: 100,
    maturityTimestamp: BigInt(START + c.duration),
    lowLiquidationPriceMultiplier: c.low,
    highLiquidationPriceMultiplier: c.high,
    makerPremiumBps: c.premiumBps,
    premiumSatoshisOverride: c.premium === undefined ? undefined : BigInt(c.premium),
    bchUsdPrice: c.startPrice / 100,
  };
  const contract = await service.compileP2PContract(params);

  // Two coins on one side; the second case leaves the long side without change.
  const shortDue = Number(contract.shortRequiredFundingSatoshis);
  const longDue = Number(contract.longRequiredFundingSatoshis);
  const premium = BigInt(contract.makerPremiumSatoshis) * (c.makerSide === 'long' ? 1n : -1n);
  const parties = [
    { short: [coin(short, 9, 1, shortDue), coin(short, 9, 0, 40_000)], long: [coin(long, 8, 7, longDue + 90_000)] },
    { short: [coin(short, 9, 1, shortDue + 50_000)], long: [coin(long, 8, 7, longDue + 700)] },
  ];
  const funding = parties.map((coins) => {
    const plan = planFunding({
      contract,
      premiumSatoshis: premium,
      short: { inputs: coins.short, changeAddress: short.address },
      long: { inputs: coins.long, changeAddress: long.address },
    });
    return {
      premiumSatoshis: Number(premium),
      short: plain(coins.short),
      long: plain(coins.long),
      unsignedTransactionHex: plan.unsignedTransactionHex,
      walletConnectRequests: {
        short: toWalletConnectJson(plan.short.walletConnectRequest),
        long: toWalletConnectJson(plan.long.walletConnectRequest),
      },
    };
  });

  const funded: shared.MatchedContract = {
    ...contract,
    status: 'funded',
    fundingTxId: 'cd'.repeat(32),
    fundingOutputIndex: 0,
    fundingSatoshis: shared.expectedContractOutputSatoshis(contract).toString(),
  };
  const closes = [];
  for (const [kind, at] of [['early_maturation', c.startPrice + 100], ['refund', undefined]] as const) {
    const plan = await planMutualClose(service, funded, kind, at === undefined ? undefined : BigInt(at));
    closes.push({
      kind,
      settlementPrice: at ?? null,
      shortPayoutSatoshis: plan.shortPayoutSatoshis.toString(),
      longPayoutSatoshis: plan.longPayoutSatoshis.toString(),
      unsignedTransactionHex: plan.unsignedTransactionHex,
      walletConnectRequests: plan.walletConnectRequests,
    });
  }

  const window = {
    startTimestamp: BigInt(contract.startTimestamp),
    maturityTimestamp: BigInt(contract.maturityTimestamp),
    lowLiquidationPrice: BigInt(contract.lowLiquidationPrice),
    highLiquidationPrice: BigInt(contract.highLiquidationPrice),
  };
  const settlements = [];
  for (const messages of [
    [price(START + 60, 101, c.startPrice), price(START + 120, 102, c.liquidates)],
    [price(START + c.duration - 30, 900, c.startPrice), price(START + c.duration + 30, 901, c.matures)],
  ]) {
    const signed = messages.map((m) => toSignedPriceMessage(m.messageHex, m.signatureHex));
    const scan = scanForSettlement(window, signed, signed[0].priceSequence);
    const evaluation = await service.evaluateSettlement(funded, scan);
    const before = new Set(provider.sent.keys());
    await service.settleContract(funded, evaluation);
    const sent = [...provider.sent].filter(([txid]) => !before.has(txid));
    if (sent.length !== 1) throw new Error('expected one settlement');
    settlements.push({ messages, evaluation, txid: sent[0][0], transactionHex: sent[0][1] });
  }
  return { case: { ...c, premium: c.premium ?? null }, contract, funding, closes, settlements };
}

function offerVector(seriesId: string, side: shared.ContractSide, lots: number, fill: number, limitPremiumBps: number) {
  const entry = { ...shared.ORACLE_CATALOG[0], publicKey: oracle.pubkeyHex };
  const shape = shared.offerShapeForSeries(shared.parseSeriesId(seriesId), entry);
  const owner = key(5);
  const taker = key(6);
  const request = {
    side,
    lots,
    limitPremiumBps,
    referencePrice: 41_234,
    priceRangeBps: 333,
    nowSeconds: START,
    validForSeconds: 7_201,
    feeBps: shared.offerFeeBpsForShape(shape, { bps: 0n, feeMultiplier: 1.5 }),
  };
  const terms = shared.buildOfferTerms({ ...request, shape, ownerPubkey: owner.pubkeyHex });
  const coins = [coin(owner, 11, 2, Number(shared.requiredOfferSatoshis(terms))), coin(owner, 12, 0, 5_000)].map(
    ({ lockingBytecodeHex, ...rest }) => ({ ...rest, lockingBytecode: hexToBin(lockingBytecodeHex) }),
  );
  const funding = shared.buildOfferFundingTransaction({ terms, coins, changeLockingBytecode: owner.locking });
  const offerCoin = { txid: '07'.repeat(32), vout: 0, satoshis: funding.satoshis };
  const start = price(START + 60, 500, 41_100);
  const takerCoins = [{ txid: '0d'.repeat(32), vout: 1, satoshis: 2_000_000_000n, lockingBytecode: taker.locking }];
  const offerLeg: shared.FillLeg = { kind: 'offer', terms, coin: offerCoin };
  const takerLeg: shared.FillLeg = {
    kind: 'coins',
    party: { pubkey: taker.pubkeyHex, publicKeyHash: taker.pkh },
    coins: takerCoins,
    changeLockingBytecode: taker.locking,
  };
  const feeOutputs = [{ lockingBytecode: key(8).locking, valueSatoshis: 1_500n }];
  const plan = shared.buildFillTransaction({
    shape: terms,
    short: side === 'short' ? offerLeg : takerLeg,
    long: side === 'short' ? takerLeg : offerLeg,
    start,
    lots: fill,
    premiumBps: limitPremiumBps,
    feeOutputs,
  });
  const hex = (transaction: Parameters<typeof encodeTransaction>[0]) => binToHex(encodeTransaction(transaction));
  return {
    seriesId,
    request,
    terms,
    maxWindowSeconds: shared.maxOfferWindowSeconds(shape, side),
    redeemScriptHex: binToHex(shared.offerRedeemScript(terms)),
    address: shared.lockingBytecodeToAddress(shared.offerLockingBytecode(terms), 'bchtest'),
    announcementHex: binToHex(shared.encodeOfferAnnouncement(terms)),
    satoshis: Number(funding.satoshis),
    fundingHex: hex(funding.transaction),
    cancelHex: hex(shared.buildOfferCancelTransaction({ terms, coin: offerCoin }).transaction),
    refundHex: hex(shared.buildOfferRefundTransaction({ terms, coin: offerCoin }).transaction),
    fill: {
      start,
      lots: fill,
      hedgeScriptHex: binToHex(plan.hedgeScript),
      transactionHex: hex(plan.transaction),
      shortPays: Number(plan.shortPays),
      longPays: Number(plan.longPays),
    },
    takeCostLimit: Number(shared.takeCostLimit(terms, 41_100n, fill)),
  };
}

const economies = [
  { startPrice: 17_669, mode: 'hedge', side: 'short', collateralBch: 1, low: 0.5, high: 10 },
  { startPrice: 40_000, mode: 'long', side: 'long', collateralBch: 0.37, low: 0.75, high: 10 },
  { startPrice: 39_999.6, mode: 'short', side: 'short', collateralBch: 12.5, low: 0.5, high: 2 },
  { startPrice: 17_669, mode: 'long', side: 'short', collateralBch: 0, low: 0.8712998, high: 1.1477 },
  { startPrice: 3, mode: 'hedge', side: 'long', collateralBch: 900_000, low: 0.165, high: 10 },
].map((e) => {
  const economy = shared.computeContractEconomyFromCollateral({
    ...(e as { startPrice: number; mode: shared.ContractMode; side: shared.ContractSide; collateralBch: number }),
    lowLiquidationPriceMultiplier: e.low,
    highLiquidationPriceMultiplier: e.high,
  });
  const curve = shared.generatePayoutCurve({ ...economy, attestationScaling: 100 });
  return { request: e, economy, curve };
});

const leverage = [0, 0.1, 0.13, 0.25, 0.3333333, 0.835, 1, 1.15, 1.2, 1.5, 2, 3, 7, 100].map((x) => ({
  x,
  protection: shared.protectionToLowMultiplier(x),
  long: shared.longLeverageToLowMultiplier(x),
  short: shared.shortLeverageToHighMultiplier(x),
}));

const digest = sha256.hash(new Uint8Array([1, 2, 3]));
const proof = shared.buildProofTransaction({
  coins: [coin(short, 9, 1, 700), coin(short, 9, 0, 546)].map((c) => ({ ...c, lockingBytecode: short.locking })),
  digest,
  changeLockingBytecode: short.locking,
});

const vectors = {
  contracts: await Promise.all(CASES.map(contractVector)),
  offers: [
    offerVector('USD-HEDGE-1D', 'short', 25, 25, 10),
    offerVector('USD-LONG_4X-30D', 'long', 100, 40, -15),
    offerVector('USD-SHORT_2X-90D', 'short', 7, 3, 80),
    offerVector('USD-LONG_2X-7D', 'long', 1, 1, 0),
  ],
  economies,
  leverage,
  proof: { digestHex: binToHex(digest), transactionHex: binToHex(encodeTransaction(proof.transaction)) },
  oracles: shared.ORACLE_CATALOG,
  seriesIds: shared.listSeriesIds(['USD', 'EUR']),
  fundingInputsDigestHex: binToHex(
    shared.fundingInputsSigningDigest({ contractAddress: long.address, side: 'long', outpoints: ['aa:0', 'bb:12'], changeAddress: short.address }),
  ),
};
fs.writeFileSync(new URL('./typescript.json', import.meta.url), `${JSON.stringify(plain(vectors), null, 1)}\n`);
