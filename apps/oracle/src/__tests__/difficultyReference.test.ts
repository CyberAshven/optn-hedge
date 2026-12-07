import http from 'node:http';
import { afterEach, describe, expect, it } from 'vitest';
import {
  asicEfficiencyGhPerJoule,
  fetchBchnDifficultySample,
  impliedBchUsdFromDifficulty,
  isWithinReferenceBand,
} from '../difficultyReference.js';

// 2026-12-07T00:00:00Z
const DEC_2026 = 1_796_601_600;

describe('difficulty price reference', () => {
  it('2026 efficiency curve gives ~105 GH/J in Dec 2026', () => {
    expect(asicEfficiencyGhPerJoule(DEC_2026)).toBeCloseTo(105, 0);
  });

  it('BCH difficulty ~5.45e11 at 3.125 BCH reward gives ~1.98 MWh and ~$198 at $100/MWh', () => {
    const ref = impliedBchUsdFromDifficulty(
      { difficulty: 5.446e11, rewardBch: 3.125, unixSeconds: DEC_2026 },
      100,
    );
    expect(ref.mwhPerBch).toBeCloseTo(1.98, 1);
    expect(ref.usdPerBch).toBeGreaterThan(190);
    expect(ref.usdPerBch).toBeLessThan(206);
  });

  it('scales linearly with difficulty and USD/MWh, inversely with reward', () => {
    const base = impliedBchUsdFromDifficulty(
      { difficulty: 1e11, rewardBch: 3.125, unixSeconds: DEC_2026 },
      100,
    ).usdPerBch;
    expect(
      impliedBchUsdFromDifficulty({ difficulty: 2e11, rewardBch: 3.125, unixSeconds: DEC_2026 }, 100)
        .usdPerBch,
    ).toBeCloseTo(base * 2, 6);
    expect(
      impliedBchUsdFromDifficulty({ difficulty: 1e11, rewardBch: 6.25, unixSeconds: DEC_2026 }, 100)
        .usdPerBch,
    ).toBeCloseTo(base / 2, 6);
    expect(
      impliedBchUsdFromDifficulty({ difficulty: 1e11, rewardBch: 3.125, unixSeconds: DEC_2026 }, 50)
        .usdPerBch,
    ).toBeCloseTo(base / 2, 6);
  });

  it('rejects non-positive inputs', () => {
    expect(() =>
      impliedBchUsdFromDifficulty({ difficulty: 0, rewardBch: 3.125, unixSeconds: DEC_2026 }, 100),
    ).toThrow();
    expect(() =>
      impliedBchUsdFromDifficulty({ difficulty: 1, rewardBch: 3.125, unixSeconds: DEC_2026 }, 0),
    ).toThrow();
  });

  it('band edges are inclusive', () => {
    const band = { lowFactor: 0.25, highFactor: 4 };
    expect(isWithinReferenceBand(25, 100, band)).toBe(true);
    expect(isWithinReferenceBand(24.99, 100, band)).toBe(false);
    expect(isWithinReferenceBand(400, 100, band)).toBe(true);
    expect(isWithinReferenceBand(400.01, 100, band)).toBe(false);
  });
});

describe('BCHN RPC sample', () => {
  let server: http.Server | null = null;
  afterEach(async () => {
    if (server) await new Promise<void>((r) => server!.close(() => r()));
    server = null;
  });

  it('averages difficulty and reward over the last N blocks', async () => {
    const auths: string[] = [];
    server = http.createServer((req, res) => {
      auths.push(String(req.headers.authorization));
      let raw = '';
      req.on('data', (c) => (raw += c));
      req.on('end', () => {
        const { method, params } = JSON.parse(raw) as { method: string; params: unknown[] };
        const h = params[0] as number;
        let result: unknown;
        if (method === 'getblockcount') result = 1000;
        if (method === 'getblockheader') result = { difficulty: h === 1000 ? 300 : 100, time: DEC_2026 + h };
        if (method === 'getblockstats') result = { subsidy: 3.125, totalfee: 0.001 };
        res.setHeader('Content-Type', 'application/json');
        res.end(JSON.stringify({ result, error: null, id: method }));
      });
    });
    await new Promise<void>((r) => server!.listen(0, '127.0.0.1', r));
    const addr = server.address();
    if (!addr || typeof addr === 'string') throw new Error('bind');

    const sample = await fetchBchnDifficultySample({
      url: `http://127.0.0.1:${addr.port}`,
      username: 'u',
      password: 'p',
      blocks: 2,
    });
    expect(sample.difficulty).toBe(200);
    expect(sample.rewardBch).toBeCloseTo(3.126, 9);
    expect(sample.unixSeconds).toBe(DEC_2026 + 1000);
    expect(sample.height).toBe(1000);
    expect(auths[0]).toBe(`Basic ${Buffer.from('u:p').toString('base64')}`);
  });
});
