import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { encodePrivateKeyWif, hexToBin } from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { afterEach, describe, expect, it } from 'vitest';
import { MAX_CLOCK_REGRESSION_SECONDS, OptnPriceOracleSigner } from '../signer.js';

const WIF_A = encodePrivateKeyWif(new Uint8Array(32).fill(42), 'mainnet');
const WIF_B = encodePrivateKeyWif(new Uint8Array(32).fill(43), 'mainnet');
const T0 = 1_796_601_600;

const dirs: string[] = [];
afterEach(async () => {
  await Promise.all(dirs.splice(0).map((d) => fs.rm(d, { recursive: true, force: true })));
});

async function tempDir(): Promise<string> {
  const d = await fs.mkdtemp(path.join(os.tmpdir(), 'optn-signer-'));
  dirs.push(d);
  return d;
}

function signer(
  dataDir: string,
  opts: { wif?: string; allowFreshStart?: boolean; nowSeconds?: () => number } = {},
) {
  return new OptnPriceOracleSigner({
    privateKeyWif: opts.wif ?? WIF_A,
    dataDir,
    operatorName: 'OPTN Labs',
    operatorWebsite: 'https://optnhedge.com',
    attestationScaling: 100,
    attestationPeriodMs: 60_000,
    endingTimestamp: 1_900_000_000,
    allowFreshStart: opts.allowFreshStart ?? true,
    now: () => (opts.nowSeconds ? opts.nowSeconds() : T0) * 1000,
  });
}

describe('oracle signer: no equivocation', () => {
  it('concurrent signPrice calls get unique, consecutive sequences', async () => {
    const s = signer(':memory:');
    await s.init();
    const prices = [100, 101, 102, 103, 104, 105, 106, 107];
    const records = await Promise.all(prices.map((p) => s.signPrice(p)));
    const seqs = records.map((r) => r.priceSequence).sort((a, b) => a! - b!);
    expect(new Set(seqs).size).toBe(prices.length);
    expect(seqs[seqs.length - 1]! - seqs[0]!).toBe(prices.length - 1);
    for (const r of records) {
      const ok = await OracleData.verifyMessageSignature(
        hexToBin(r.message),
        hexToBin(r.signature),
        hexToBin(s.publicKeyHex),
      );
      expect(ok).toBe(true);
    }
  });

  it('refuses to start without a state file unless fresh start is allowed', async () => {
    const dir = await tempDir();
    await expect(signer(dir, { allowFreshStart: false }).init()).rejects.toThrow(
      /Refusing to start/,
    );
    await expect(signer(dir, { allowFreshStart: true }).init()).resolves.toBeUndefined();
  });

  it('resumes from persisted state after restart and never reuses a sequence', async () => {
    const dir = await tempDir();
    const first = signer(dir);
    await first.init();
    const a = await first.signPrice(188.12);

    const restarted = signer(dir, { allowFreshStart: false });
    await restarted.init();
    const b = await restarted.signPrice(189.5);
    expect(b.priceSequence).toBe(a.priceSequence! + 1);
    expect(b.messageSequence).toBe(a.messageSequence + 1);
  });

  it('refuses a state file that belongs to another key', async () => {
    const dir = await tempDir();
    const a = signer(dir);
    await a.init();
    await expect(signer(dir, { wif: WIF_B }).init()).rejects.toThrow(/belongs to/);
  });

  it('halts when a relay holds a higher message sequence (rolled-back state)', async () => {
    const s = signer(':memory:');
    await s.init();
    await s.signPrice(188);
    const local = s.lastMessageSequence;
    expect(() => s.assertNotBehind(local)).not.toThrow();
    expect(() => s.assertNotBehind(local + 1)).toThrow(/rolled back/);
    await expect(s.signPrice(189)).rejects.toThrow(/halted/);
  });

  it('halts on a clock running backwards beyond the allowance (+/-1 s)', async () => {
    let now = T0;
    const s = signer(':memory:', { nowSeconds: () => now });
    await s.init();
    await s.signPrice(188);

    now = T0 - MAX_CLOCK_REGRESSION_SECONDS;
    const ok = await s.signPrice(188.5);
    expect(ok.messageTimestamp).toBe(T0);

    now = T0 - MAX_CLOCK_REGRESSION_SECONDS - 1;
    await expect(s.signPrice(189)).rejects.toThrow(/behind the last signed timestamp/);
    await expect(s.signPrice(189)).rejects.toThrow(/halted/);
  });

  it('halts and serves nothing new when the state write fails', async () => {
    const dir = await tempDir();
    const s = signer(dir);
    await s.init();
    const before = s.getLatestPrice();
    // Make the directory unwritable so the durable write fails.
    await fs.chmod(dir, 0o500);
    try {
      await expect(s.signPrice(190)).rejects.toThrow(/Failed to persist/);
    } finally {
      await fs.chmod(dir, 0o700);
    }
    expect(s.getLatestPrice()).toEqual(before);
    await expect(s.signPrice(191)).rejects.toThrow(/halted/);
  });

  it('rejects prices that do not fit a signed 32-bit price value', async () => {
    const s = signer(':memory:');
    await s.init();
    await expect(s.signPrice(0)).rejects.toThrow(/Invalid scaled/);
    await expect(s.signPrice(21_474_836.47)).rejects.toThrow(/Invalid scaled/);
    await expect(s.signPrice(21_474_836.46)).resolves.toBeDefined();
  });
});
