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
  /** ENDING_TIMESTAMP value carried by the latest published metadata set. */
  publishedEndingTimestamp?: number;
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
  /** Unix seconds until which this oracle commits to keep signing (metadata -5). */
  endingTimestamp: number;
  /** Optional public relay URL (metadata -3). */
  relayServerUrl?: string | null;
  /**
   * Allow starting with no state file. Only for a brand-new key: restarting an
   * existing key from sequence 0 would sign different prices under sequence
   * numbers that are already public.
   */
  allowFreshStart?: boolean;
  maxHistory?: number;
  /** Wall clock in milliseconds (injectable for tests). */
  now?: () => number;
}

/** How far the wall clock may run behind the last signed timestamp before signing halts. */
export const MAX_CLOCK_REGRESSION_SECONDS = 120;

/**
 * Write a file so it survives a crash: write temp file, fsync it, rename over
 * the target, fsync the directory.
 */
async function writeFileDurable(filePath: string, contents: string): Promise<void> {
  const tmp = `${filePath}.tmp`;
  const handle = await fs.open(tmp, 'w');
  try {
    await handle.writeFile(contents, 'utf8');
    await handle.sync();
  } finally {
    await handle.close();
  }
  await fs.rename(tmp, filePath);
  const dir = await fs.open(path.dirname(filePath), 'r');
  try {
    await dir.sync();
  } finally {
    await dir.close();
  }
}

/**
 * Self-hosted OPTN PriceOracle signer.
 *
 * AnyHedge v0.12 accepts any two validly signed messages with consecutive price
 * sequences, so the signer must never sign two different messages under one
 * sequence number. Rules enforced here:
 * - one signing operation at a time (internal queue);
 * - the new state is fsynced to disk before it becomes visible to readers, so
 *   nothing is ever served that a restart could forget and re-sign differently;
 * - a failed write halts the signer until restart;
 * - no silent restart from sequence 0 and no key/state mismatch;
 * - timestamps never go backwards, and a clock far behind the last signed
 *   timestamp halts signing.
 */
export class OptnPriceOracleSigner {
  readonly publicKeyHex: string;
  private readonly privateKeyWif: string;
  private readonly stateFilePath: string | null;
  private readonly maxHistory: number;
  private readonly options: OptnOracleSignerOptions;
  private readonly now: () => number;
  private state: PersistedSignerState;
  private queue: Promise<unknown> = Promise.resolve();
  private haltedReason: string | null = null;

  constructor(options: OptnOracleSignerOptions) {
    const decoded = decodePrivateKeyWif(options.privateKeyWif);
    if (typeof decoded === 'string') {
      throw new Error(`Invalid OPTN_ORACLE_PRIVATE_KEY_WIF: ${decoded}`);
    }
    const pub = secp256k1.derivePublicKeyCompressed(decoded.privateKey);
    if (typeof pub === 'string') {
      throw new Error(`Failed to derive oracle public key: ${pub}`);
    }
    if (!Number.isInteger(options.endingTimestamp) || options.endingTimestamp <= 0) {
      throw new Error('Oracle signer requires a positive integer endingTimestamp.');
    }

    this.privateKeyWif = options.privateKeyWif;
    this.publicKeyHex = binToHex(pub);
    this.maxHistory = options.maxHistory ?? 200;
    this.options = options;
    this.now = options.now ?? Date.now;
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

  get halted(): string | null {
    return this.haltedReason;
  }

  get lastMessageSequence(): number {
    return this.state.lastMessageSequence;
  }

  /** Serialise every state-changing operation. */
  private exclusive<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.queue.then(fn, fn);
    this.queue = run.catch(() => undefined);
    return run;
  }

  async init(): Promise<void> {
    if (this.stateFilePath) {
      await fs.mkdir(path.dirname(this.stateFilePath), { recursive: true });
      let raw: string | null = null;
      try {
        raw = await fs.readFile(this.stateFilePath, 'utf8');
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
      }
      if (raw === null) {
        if (!this.options.allowFreshStart) {
          throw new Error(
            `No oracle signer state at ${this.stateFilePath}. Refusing to start: ` +
              'a restarted key would re-sign sequence numbers that are already public. ' +
              'Restore the state file, or set ORACLE_SIGNER_ALLOW_FRESH_START=true only for a brand-new key.',
          );
        }
      } else {
        const parsed = JSON.parse(raw) as PersistedSignerState;
        if (parsed.publicKeyHex !== this.publicKeyHex) {
          throw new Error(
            `Oracle signer state belongs to ${parsed.publicKeyHex}, not ${this.publicKeyHex}. Refusing to start.`,
          );
        }
        this.state = {
          publicKeyHex: this.publicKeyHex,
          lastMessageSequence: parsed.lastMessageSequence ?? 0,
          lastPriceSequence: parsed.lastPriceSequence ?? 0,
          lastTimestamp: parsed.lastTimestamp ?? 0,
          publishedEndingTimestamp: parsed.publishedEndingTimestamp,
          metadataMessages: parsed.metadataMessages ?? [],
          priceMessages: parsed.priceMessages ?? [],
        };
      }
    }

    if (
      this.state.metadataMessages.length === 0 ||
      this.state.publishedEndingTimestamp !== this.options.endingTimestamp
    ) {
      await this.exclusive(() => this.publishMetadata());
    }
  }

  /**
   * Halt if any relay already holds a higher message sequence for this key:
   * local state has been rolled back, and continuing would fork history.
   */
  assertNotBehind(highestPublishedMessageSequence: number): void {
    if (highestPublishedMessageSequence > this.state.lastMessageSequence) {
      this.haltedReason =
        `Relay holds message sequence ${highestPublishedMessageSequence} but local state ends at ` +
        `${this.state.lastMessageSequence}; signer state was rolled back.`;
      throw new Error(this.haltedReason);
    }
  }

  private async commit(next: PersistedSignerState): Promise<void> {
    if (this.stateFilePath) {
      try {
        await writeFileDurable(this.stateFilePath, JSON.stringify(next, null, 2));
      } catch (error) {
        this.haltedReason = `Failed to persist signer state: ${
          error instanceof Error ? error.message : String(error)
        }`;
        throw new Error(this.haltedReason);
      }
    }
    // Only now does the new message become visible to readers.
    this.state = next;
  }

  private nextTimestamp(explicitTimestamp?: number): number {
    const now = explicitTimestamp ?? Math.floor(this.now() / 1000);
    if (now < this.state.lastTimestamp - MAX_CLOCK_REGRESSION_SECONDS) {
      this.haltedReason =
        `Clock is ${this.state.lastTimestamp - now}s behind the last signed timestamp; refusing to sign.`;
      throw new Error(this.haltedReason);
    }
    return Math.max(now, this.state.lastTimestamp);
  }

  private assertRunning(): void {
    if (this.haltedReason) {
      throw new Error(`Oracle signer halted: ${this.haltedReason}`);
    }
  }

  private async publishMetadata(): Promise<void> {
    this.assertRunning();
    const o = this.options;
    const entries: Array<[number, string]> = [
      [-1, o.operatorName],
      [-2, o.operatorWebsite],
      ...(o.relayServerUrl ? ([[-3, o.relayServerUrl]] as Array<[number, string]>) : []),
      [-5, String(o.endingTimestamp)],
      [-6, String(o.attestationScaling)],
      [-7, String(o.attestationPeriodMs)],
    ];

    const ts = this.nextTimestamp();
    const next: PersistedSignerState = {
      ...this.state,
      metadataMessages: [...this.state.metadataMessages],
      priceMessages: [...this.state.priceMessages],
    };
    for (const [metadataType, value] of entries) {
      const msgSeq = next.lastMessageSequence + 1;
      const msgBin = await OracleData.createMetadataMessage(
        ts,
        msgSeq,
        metadataType,
        utf8ToBin(value),
      );
      const sigBin = await OracleData.signMessage(msgBin, this.privateKeyWif);
      next.lastMessageSequence = msgSeq;
      next.lastTimestamp = ts;
      next.metadataMessages.unshift({
        message: binToHex(msgBin),
        publicKey: this.publicKeyHex,
        signature: binToHex(sigBin),
        messageTimestamp: ts,
        messageSequence: msgSeq,
      });
    }
    next.metadataMessages.length = Math.min(next.metadataMessages.length, 50);
    next.publishedEndingTimestamp = o.endingTimestamp;
    await this.commit(next);
  }

  signPrice(
    humanPriceUsd: number,
    explicitTimestamp?: number,
  ): Promise<SignedOracleMessageDto> {
    return this.exclusive(async () => {
      this.assertRunning();
      const scaled = Math.round(humanPriceUsd * this.options.attestationScaling);
      if (!Number.isFinite(scaled) || scaled <= 0 || scaled >= 2_147_483_647) {
        throw new Error(`Invalid scaled oracle price: ${scaled}`);
      }

      const ts = this.nextTimestamp(explicitTimestamp);
      const msgSeq = this.state.lastMessageSequence + 1;
      const priceSeq = this.state.lastPriceSequence + 1;

      const msgBin = await OracleData.createPriceMessage(ts, msgSeq, priceSeq, scaled);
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

      const priceMessages = [record, ...this.state.priceMessages].slice(0, this.maxHistory);
      await this.commit({
        ...this.state,
        lastMessageSequence: msgSeq,
        lastPriceSequence: priceSeq,
        lastTimestamp: ts,
        priceMessages,
      });
      return record;
    });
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
