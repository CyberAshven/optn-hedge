import { spawnSync } from 'node:child_process';
import path from 'node:path';
import {
  CashAddressType,
  SigningSerializationFlag,
  binToHex,
  decodePrivateKeyWif,
  decodeTransaction,
  encodeCashAddress,
  encodeDataPush,
  encodePrivateKeyWif,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hashTransaction,
  hexToBin,
  lockingBytecodeToCashAddress,
  secp256k1,
  type Output,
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

export const REPO_ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../../../..');

/** Builds (or reuses) the matching engine's release binary wherever CARGO_TARGET_DIR points. */
export function buildMatchEngine(): string {
  const build = spawnSync(
    'cargo',
    ['build', '--locked', '--release', '-p', 'optn-match', '--message-format=json'],
    { cwd: REPO_ROOT, encoding: 'utf8', env: { CARGO_BUILD_JOBS: '10', ...process.env } },
  );
  if (build.status !== 0) throw new Error(`cargo build failed: ${build.stderr}`);
  for (const line of build.stdout.split('\n')) {
    if (!line.startsWith('{')) continue;
    const message = JSON.parse(line) as { reason?: string; executable?: string | null };
    if (message.reason === 'compiler-artifact' && message.executable?.endsWith('optn-match')) {
      return message.executable;
    }
  }
  throw new Error('cargo did not report the optn-match executable');
}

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
  medianTimePast = 0;
  async getMedianTimePast(): Promise<number> {
    return this.medianTimePast;
  }
  readonly broadcasts: string[] = [];

  /** Records the tx and makes its outputs spendable, like a mempool accept. */
  async sendRawTransaction(transactionHex: string): Promise<string> {
    const tx = decodeTransaction(hexToBin(transactionHex));
    if (typeof tx === 'string') throw new Error(tx);
    const txid = hashTransaction(hexToBin(transactionHex));
    for (const input of tx.inputs) {
      const spentTxid = binToHex(input.outpointTransactionHash);
      for (const [address, list] of this.utxos) {
        if (list.some((u) => u.txid === spentTxid && u.vout === input.outpointIndex)) this.recordHistory(address, txid);
        this.utxos.set(
          address,
          list.filter((u) => !(u.txid === spentTxid && u.vout === input.outpointIndex)),
        );
      }
    }
    this.broadcasts.push(transactionHex);
    this.addTransaction(txid, transactionHex, tx.outputs);
    return txid;
  }

  addTransaction(txid: string, hex: string, outputs: ReadonlyArray<Output>): void {
    this.transactions.set(txid, hex);
    outputs.forEach((output, vout) => {
      const address = lockingBytecodeToCashAddress({
        bytecode: output.lockingBytecode,
        prefix: 'bitcoincash',
      });
      if (typeof address === 'string') return;
      const list = this.utxos.get(address.address) ?? [];
      list.push({ txid, vout, satoshis: output.valueSatoshis, height: 0 });
      this.utxos.set(address.address, list);
      this.recordHistory(address.address, txid);
    });
  }

  private recordHistory(address: string, txid: string): void {
    const entries = this.history.get(address) ?? [];
    if (!entries.some((entry) => entry.txid === txid)) entries.push({ txid, height: 0 });
    this.history.set(address, entries);
  }

  /** Puts a transaction in a block. */
  confirm(txid: string, height = 900_001): void {
    for (const coins of this.utxos.values()) {
      for (const coin of coins) if (coin.txid === txid) coin.height = height;
    }
    for (const entries of this.history.values()) {
      for (const entry of entries) if (entry.txid === txid) entry.height = height;
    }
  }

  /** Removes an unconfirmed transaction, as when a conflicting one wins; its inputs are unspent again. */
  forget(txid: string): void {
    const tx = decodeTransaction(hexToBin(this.transactions.get(txid) ?? ''));
    if (typeof tx === 'string') throw new Error(tx);
    this.transactions.delete(txid);
    for (const [address, list] of this.utxos) this.utxos.set(address, list.filter((u) => u.txid !== txid));
    for (const [address, list] of this.history) this.history.set(address, list.filter((e) => e.txid !== txid));
    for (const input of tx.inputs) {
      const sourceTxid = binToHex(input.outpointTransactionHash);
      const source = decodeTransaction(hexToBin(this.transactions.get(sourceTxid) ?? ''));
      if (typeof source === 'string') continue;
      const output = source.outputs[input.outpointIndex];
      const address = lockingBytecodeToCashAddress({ bytecode: output.lockingBytecode, prefix: 'bitcoincash' });
      if (typeof address === 'string') continue;
      const coin = { txid: sourceTxid, vout: input.outpointIndex, satoshis: output.valueSatoshis, height: 0 };
      this.utxos.set(address.address, [...(this.utxos.get(address.address) ?? []), coin]);
    }
  }

  /** Creates a tx paying `amounts` to `address` and returns the "txid:vout" outpoints. */
  fund(address: string, amounts: ReadonlyArray<bigint>, salt: number): string[] {
    const lockingBytecode = hexToBin(addressToLockingBytecodeHex(address));
    const bin = encodeTransaction({
      version: 2,
      locktime: 0,
      inputs: [
        {
          outpointTransactionHash: new Uint8Array(32).fill(salt & 0xff),
          outpointIndex: salt,
          sequenceNumber: 0xffffffff,
          unlockingBytecode: new Uint8Array(),
        },
      ],
      outputs: amounts.map((valueSatoshis) => ({ lockingBytecode, valueSatoshis })),
    });
    const txid = hashTransaction(bin);
    const tx = decodeTransaction(bin);
    if (typeof tx === 'string') throw new Error(tx);
    this.addTransaction(txid, binToHex(bin), tx.outputs);
    return amounts.map((_, vout) => `${txid}:${vout}`);
  }
}

const SIGHASH_ALL_FORKID = SigningSerializationFlag.allOutputs | SigningSerializationFlag.forkId;

/** Parser from the WalletConnect BCH spec (wc2-bch-bcr) for libauth `stringify` JSON. */
export function parseWalletConnectJson(json: string): unknown {
  return JSON.parse(json, (_key, value) => {
    if (typeof value === 'string') {
      const bigint = /^<bigint: (?<v>[0-9]*)n>$/.exec(value);
      if (bigint?.groups) return BigInt(bigint.groups.v);
      const bytes = /^<Uint8Array: 0x(?<hex>[0-9a-f]*)>$/u.exec(value);
      if (bytes?.groups) return hexToBin(bytes.groups.hex);
    }
    return value;
  });
}

/**
 * Acts like a wallet answering `bch_signTransaction`: signs (Schnorr,
 * SIGHASH_ALL|FORKID) every input with an empty unlocking bytecode whose
 * source output is this key's P2PKH, and returns the signed tx hex.
 */
export function walletSignTransaction(
  walletConnectJson: string,
  wif: string,
  sighashType: number = SIGHASH_ALL_FORKID,
): string {
  const request = parseWalletConnectJson(walletConnectJson) as {
    transaction: string;
    sourceOutputs: Output[];
  };
  const key = decodePrivateKeyWif(wif);
  if (typeof key === 'string') throw new Error(key);
  const publicKey = secp256k1.derivePublicKeyCompressed(key.privateKey);
  if (typeof publicKey === 'string') throw new Error(publicKey);
  const ownLock = binToHex(flattenBinArray([hexToBin('76a914'), hash160(publicKey), hexToBin('88ac')]));
  const transaction = decodeTransaction(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  const inputs = transaction.inputs.map((input, index) => {
    const source = request.sourceOutputs[index];
    if (input.unlockingBytecode.length > 0 || binToHex(source.lockingBytecode) !== ownLock) {
      return input;
    }
    const serialization = generateSigningSerializationBCH(
      { inputIndex: index, sourceOutputs: request.sourceOutputs, transaction },
      { coveredBytecode: source.lockingBytecode, signingSerializationType: Uint8Array.of(sighashType) },
    );
    const signature = secp256k1.signMessageHashSchnorr(key.privateKey, hash256(serialization));
    if (typeof signature === 'string') throw new Error(signature);
    return {
      ...input,
      unlockingBytecode: flattenBinArray([
        encodeDataPush(flattenBinArray([signature, Uint8Array.of(sighashType)])),
        encodeDataPush(publicKey),
      ]),
    };
  });
  return binToHex(encodeTransaction({ ...transaction, inputs }));
}

/** Schnorr signature (hex) over a 32-byte digest, as a bot or SDK would send. */
export function signDigestSchnorr(digest: Uint8Array, wif: string): string {
  const key = decodePrivateKeyWif(wif);
  if (typeof key === 'string') throw new Error(key);
  const signature = secp256k1.signMessageHashSchnorr(key.privateKey, digest);
  if (typeof signature === 'string') throw new Error(signature);
  return binToHex(signature);
}

/** A transaction that spends one coin to nowhere in particular; for code that only looks at inputs. */
export function buildSpendingTransaction(txid: string, vout: number): { txid: string; hex: string } {
  const bin = encodeTransaction({
    version: 2,
    locktime: 0,
    inputs: [
      {
        outpointTransactionHash: hexToBin(txid),
        outpointIndex: vout,
        sequenceNumber: 0xffffffff,
        unlockingBytecode: new Uint8Array(),
      },
    ],
    outputs: [{ lockingBytecode: hexToBin('6a'), valueSatoshis: 0n }],
  });
  return { txid: hashTransaction(bin), hex: binToHex(bin) };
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
