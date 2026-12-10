import {
  CashAddressType,
  binToHex,
  encodeCashAddress,
  encodePrivateKeyWif,
  encodeTransaction,
  hash160,
  hashTransaction,
  hexToBin,
  secp256k1,
} from '@bitauth/libauth';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import { OracleData } from '@generalprotocols/price-oracle';
import {
  OPTN_HEDGE_FEE_CONFIG,
  ORACLE_CATALOG,
  type MatchedContract,
  type OracleCatalogEntry,
} from '@optn-hedge/shared';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import type { ChainClient, ChainHistoryEntry, ChainUtxo } from '../services/chainClient.js';
import { addressToLockingBytecodeHex, expectedContractOutputSatoshis } from '../services/fundingVerifier.js';
import { OracleService } from '../services/oracleService.js';
import { OrderbookService } from '../services/orderbookService.js';
import { StateStore } from '../store.js';

export const TEST_FEE_CONFIG = {
  ...OPTN_HEDGE_FEE_CONFIG,
  recipients: [
    { id: 'recipient-a', address: 'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue' },
    { id: 'recipient-b', address: 'bitcoincash:qq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygrg4dtdzf' },
  ],
};

export function makeTestIdentity(seedByte: number) {
  const priv = new Uint8Array(32).fill(seedByte);
  const pub = secp256k1.derivePublicKeyCompressed(priv);
  if (typeof pub === 'string') throw new Error(pub);
  const address = encodeCashAddress({
    prefix: 'bitcoincash',
    type: CashAddressType.p2pkh,
    payload: hash160(pub),
  });
  if (typeof address === 'string') throw new Error(address);
  return {
    wif: encodePrivateKeyWif(priv, 'mainnet'),
    publicKeyHex: binToHex(pub),
    address: address.address,
  };
}

export interface SignedTestMessage {
  messageHex: string;
  signatureHex: string;
  timestamp: number;
  sequence: number;
  price: number;
}

export async function signPriceMessage(
  oracleWif: string,
  timestamp: number,
  sequence: number,
  price: number,
): Promise<SignedTestMessage> {
  const message = await OracleData.createPriceMessage(timestamp, sequence, sequence, price);
  const signature = await OracleData.signMessage(message, oracleWif);
  return {
    messageHex: binToHex(message),
    signatureHex: binToHex(signature),
    timestamp,
    sequence,
    price,
  };
}

export function seedMessage(
  oracleService: OracleService,
  oraclePublicKey: string,
  current: SignedTestMessage,
  previous?: SignedTestMessage,
): void {
  oracleService.seedTick({
    publicKey: oraclePublicKey,
    unitCode: 'USD',
    unitName: 'US Dollar',
    pairLabel: 'BCH / USD',
    attestationScaling: 100,
    messageTimestamp: current.timestamp,
    messageSequence: current.sequence,
    priceSequence: current.sequence,
    priceValue: current.price,
    humanPrice: current.price / 100,
    rawMessageHex: current.messageHex,
    signatureHex: current.signatureHex,
    previousMessageHex: previous?.messageHex,
    previousSignatureHex: previous?.signatureHex,
    fetchedAtMs: Date.now(),
  });
}

/** CashScript network provider that records broadcasts instead of sending them. */
export class CapturingNetworkProvider {
  readonly network = 'mainnet' as const;
  readonly sent = new Map<string, string>();

  async getUtxos(): Promise<never[]> {
    return [];
  }
  async getBlockHeight(): Promise<number> {
    return 900_000;
  }
  async getRawTransaction(txid: string): Promise<string> {
    const hex = this.sent.get(txid);
    if (!hex) throw new Error(`unknown tx ${txid}`);
    return hex;
  }
  async sendRawTransaction(txHex: string): Promise<string> {
    const txid = hashTransaction(hexToBin(txHex));
    this.sent.set(txid, txHex);
    return txid;
  }
}

export class FakeChain implements ChainClient {
  utxos = new Map<string, ChainUtxo[]>();
  history = new Map<string, ChainHistoryEntry[]>();
  transactions = new Map<string, string>();

  async getUtxos(address: string): Promise<ChainUtxo[]> {
    return this.utxos.get(address) ?? [];
  }
  async getHistory(address: string): Promise<ChainHistoryEntry[]> {
    return this.history.get(address) ?? [];
  }
  async getRawTransaction(txid: string): Promise<string> {
    const hex = this.transactions.get(txid);
    if (!hex) throw new Error(`unknown tx ${txid}`);
    return hex;
  }
  async getBlockHeight(): Promise<number> {
    return 900_000;
  }
  async sendRawTransaction(): Promise<string> {
    throw new Error('FakeChain does not broadcast');
  }
}

export interface FundingTxOptions {
  contractSatoshisDelta?: bigint;
  feeSatoshisDelta?: bigint;
  omitFees?: boolean;
  duplicateContractOutput?: boolean;
}

/** A funding tx shaped like the AnyHedge library's: contract output first, then fee outputs. */
export function buildFundingTransaction(
  contract: MatchedContract,
  options: FundingTxOptions = {},
): { txid: string; hex: string } {
  const contractOutput = {
    lockingBytecode: hexToBin(addressToLockingBytecodeHex(contract.contractAddress)),
    valueSatoshis:
      expectedContractOutputSatoshis(contract) + (options.contractSatoshisDelta ?? 0n),
  };
  const outputs = [contractOutput];
  if (options.duplicateContractOutput) outputs.push({ ...contractOutput });
  if (!options.omitFees) {
    for (const fee of contract.devFeeOutputs) {
      outputs.push({
        lockingBytecode: hexToBin(addressToLockingBytecodeHex(fee.address)),
        valueSatoshis: BigInt(fee.satoshis) + (options.feeSatoshisDelta ?? 0n),
      });
    }
  }
  const bin = encodeTransaction({
    version: 2,
    locktime: 0,
    inputs: [
      {
        outpointTransactionHash: new Uint8Array(32).fill(0x11),
        outpointIndex: 0,
        sequenceNumber: 0xffffffff,
        unlockingBytecode: new Uint8Array(),
      },
    ],
    outputs,
  });
  return { txid: hashTransaction(bin), hex: binToHex(bin) };
}

export interface ContractFixture {
  oracle: ReturnType<typeof makeTestIdentity>;
  store: StateStore;
  oracleService: OracleService;
  anyhedgeService: AnyHedgeService;
  provider: CapturingNetworkProvider;
  contract: MatchedContract;
  startMessage: SignedTestMessage;
}

/**
 * Compiles a real AnyHedge v0.12 hedge contract (1 BCH, low liquidation at
 * 0.75 × start price) between two test identities via the orderbook flow.
 */
export async function createContractFixture(durationInSeconds = 604_800): Promise<ContractFixture> {
  const oracle = makeTestIdentity(7);
  const maker = makeTestIdentity(11);
  const taker = makeTestIdentity(22);
  const oracleEntry: OracleCatalogEntry = { ...ORACLE_CATALOG[0], publicKey: oracle.publicKeyHex };

  const store = new StateStore(':memory:');
  await store.init();
  const oracleService = new OracleService({ primaryUrl: null, fallbackUrl: null });
  const startTs = 1_760_000_000;
  const startMessage = await signPriceMessage(oracle.wif, startTs, 100, 40_000);
  seedMessage(oracleService, oracle.publicKeyHex, startMessage);

  const provider = new CapturingNetworkProvider();
  const anyhedgeService = new AnyHedgeService(
    TEST_FEE_CONFIG,
    new AnyHedgeManager({ networkProvider: provider as never }),
  );
  const orderbook = new OrderbookService({
    store,
    oracleService,
    anyhedgeService,
    feeConfig: TEST_FEE_CONFIG,
    oracleCatalog: [oracleEntry],
    now: () => (startTs + 30) * 1000,
  });
  const { offer } = await orderbook.createOffer({
    oraclePublicKey: oracle.publicKeyHex,
    makerSide: 'short',
    mode: 'hedge',
    makerAddress: maker.address,
    makerMutualRedeemPublicKey: maker.publicKeyHex,
    collateralBch: 1,
    lowLiquidationPriceMultiplier: 0.75,
    highLiquidationPriceMultiplier: 10,
    durationInSeconds,
  });
  const contract = await orderbook.takeOffer(offer.id, {
    takerAddress: taker.address,
    takerMutualRedeemPublicKey: taker.publicKeyHex,
  });
  return { oracle, store, oracleService, anyhedgeService, provider, contract, startMessage };
}
