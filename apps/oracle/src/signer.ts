import fs from 'node:fs/promises';
import path from 'node:path';
import {
  binToHex,
  decodePrivateKeyWif,
  secp256k1,
  utf8ToBin,
} from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';

export interface SignedOracleMessageDto {
  message: string;
  publicKey: string;
  signature: string;
  messageTimestamp: number;
  messageSequence: number;
  priceSequence?: number;
  priceValue?: number;
}

interface PersistedSignerState {
  publicKeyHex: string;
  lastMessageSequence: number;
  lastPriceSequence: number;
  lastTimestamp: number;
  metadataMessages: SignedOracleMessageDto[];
  priceMessages: SignedOracleMessageDto[];
}

export interface OptnOracleSignerOptions {
  privateKeyWif: string;
  dataDir: string;
  operatorName: string;
  operatorWebsite: string;
  attestationScaling: number;
  attestationPeriodMs: number;
  maxHistory?: number;
}

/**
 * Self-hosted OPTN PriceOracle signer.
 * Signs standard 16-byte Schnorr PriceOracle messages and persists sequence counters
 * atomically so messageSequence and priceSequence remain strictly monotonic across restarts.
 */
export class OptnPriceOracleSigner {
  readonly publicKeyHex: string;
  private readonly privateKeyWif: string;
  private readonly stateFilePath: string | null;
  private readonly maxHistory: number;
  private readonly options: OptnOracleSignerOptions;
  private state: PersistedSignerState;

  constructor(options: OptnOracleSignerOptions) {
    const decoded = decodePrivateKeyWif(options.privateKeyWif);
    if (typeof decoded === 'string') {
      throw new Error(`Invalid OPTN_ORACLE_PRIVATE_KEY_WIF: ${decoded}`);
    }
    const pub = secp256k1.derivePublicKeyCompressed(decoded.privateKey);
    if (typeof pub === 'string') {
      throw new Error(`Failed to derive oracle public key: ${pub}`);
    }

    this.privateKeyWif = options.privateKeyWif;
    this.publicKeyHex = binToHex(pub);
    this.maxHistory = options.maxHistory ?? 200;
    this.options = options;
    this.stateFilePath =
      options.dataDir === ':memory:'
        ? null
        : path.join(options.dataDir, 'signer-state.json');

    this.state = {
      publicKeyHex: this.publicKeyHex,
      lastMessageSequence: 0,
      lastPriceSequence: 0,
      lastTimestamp: 0,
      metadataMessages: [],
      priceMessages: [],
    };
  }

  async init(): Promise<void> {
    if (this.stateFilePath) {
      await fs.mkdir(path.dirname(this.stateFilePath), { recursive: true });
      try {
        const raw = await fs.readFile(this.stateFilePath, 'utf8');
        const parsed = JSON.parse(raw) as PersistedSignerState;
        if (parsed.publicKeyHex === this.publicKeyHex) {
          this.state = {
            publicKeyHex: this.publicKeyHex,
            lastMessageSequence: parsed.lastMessageSequence ?? 0,
            lastPriceSequence: parsed.lastPriceSequence ?? 0,
            lastTimestamp: parsed.lastTimestamp ?? 0,
            metadataMessages: parsed.metadataMessages ?? [],
            priceMessages: parsed.priceMessages ?? [],
          };
        }
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code !== 'ENOENT') throw error;
      }
    }

    if (this.state.metadataMessages.length === 0) {
      await this.publishMetadata();
    }
  }

  private async persist(): Promise<void> {
    if (!this.stateFilePath) return;
    const tmp = `${this.stateFilePath}.tmp`;
    await fs.writeFile(tmp, JSON.stringify(this.state, null, 2), 'utf8');
    await fs.rename(tmp, this.stateFilePath);
  }

  private nextTimestamp(explicitTimestamp?: number): number {
    const now = explicitTimestamp ?? Math.floor(Date.now() / 1000);
    return Math.max(now, this.state.lastTimestamp);
  }

  private async publishMetadata(): Promise<void> {
    const entries: Array<[number, string]> = [
      [-1, this.options.operatorName],
      [-2, this.options.operatorWebsite],
      [-51, 'BCH'],
      [-52, 'USD'],
      [-53, String(this.options.attestationScaling)],
      [-54, String(this.options.attestationPeriodMs)],
    ];

    const ts = this.nextTimestamp();
    for (const [metadataType, value] of entries) {
      const msgSeq = this.state.lastMessageSequence + 1;
      const msgBin = await OracleData.createMetadataMessage(
        ts,
        msgSeq,
        metadataType,
        utf8ToBin(value),
      );
      const sigBin = await OracleData.signMessage(msgBin, this.privateKeyWif);
      this.state.lastMessageSequence = msgSeq;
      this.state.lastTimestamp = ts;
      this.state.metadataMessages.unshift({
        message: binToHex(msgBin),
        publicKey: this.publicKeyHex,
        signature: binToHex(sigBin),
        messageTimestamp: ts,
        messageSequence: msgSeq,
      });
    }
    await this.persist();
  }

  async signPrice(
    humanPriceUsd: number,
    explicitTimestamp?: number,
  ): Promise<SignedOracleMessageDto> {
    const scaled = Math.round(humanPriceUsd * this.options.attestationScaling);
    if (!Number.isFinite(scaled) || scaled <= 0) {
      throw new Error(`Invalid scaled oracle price: ${scaled}`);
    }

    const ts = this.nextTimestamp(explicitTimestamp);
    const msgSeq = this.state.lastMessageSequence + 1;
    const priceSeq = this.state.lastPriceSequence + 1;

    const msgBin = await OracleData.createPriceMessage(
      ts,
      msgSeq,
      priceSeq,
      scaled,
    );
    const sigBin = await OracleData.signMessage(msgBin, this.privateKeyWif);

    const record: SignedOracleMessageDto = {
      message: binToHex(msgBin),
      publicKey: this.publicKeyHex,
      signature: binToHex(sigBin),
      messageTimestamp: ts,
      messageSequence: msgSeq,
      priceSequence: priceSeq,
      priceValue: scaled,
    };

    this.state.lastMessageSequence = msgSeq;
    this.state.lastPriceSequence = priceSeq;
    this.state.lastTimestamp = ts;
    this.state.priceMessages.unshift(record);
    if (this.state.priceMessages.length > this.maxHistory) {
      this.state.priceMessages.length = this.maxHistory;
    }

    await this.persist();
    return record;
  }

  getPriceMessages(count = 10): SignedOracleMessageDto[] {
    return this.state.priceMessages.slice(0, Math.max(1, count));
  }

  getMetadataMessages(count = 20): SignedOracleMessageDto[] {
    return this.state.metadataMessages.slice(0, Math.max(1, count));
  }

  getLatestPrice(): SignedOracleMessageDto | null {
    return this.state.priceMessages[0] ?? null;
  }
}
