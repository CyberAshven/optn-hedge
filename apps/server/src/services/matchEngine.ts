import { spawn } from 'node:child_process';
import fs from 'node:fs';
import type { EngineBatchInput, EngineBatchResult } from '@optn-hedge/shared';

export interface MatchEngine {
  clear(input: EngineBatchInput): Promise<EngineBatchResult>;
}

const ENGINE_TIMEOUT_MS = 10_000;

/** Runs `optn-match clear`: one BatchInput JSON on stdin, one BatchResult JSON on stdout. */
export class RustMatchEngine implements MatchEngine {
  constructor(private readonly binaryPath: string) {
    if (!fs.existsSync(binaryPath)) {
      throw new Error(`optn-match binary not found at ${binaryPath}`);
    }
  }

  clear(input: EngineBatchInput): Promise<EngineBatchResult> {
    return new Promise((resolve, reject) => {
      const child = spawn(this.binaryPath, ['clear'], { stdio: ['pipe', 'pipe', 'pipe'] });
      const stdout: Buffer[] = [];
      const stderr: Buffer[] = [];
      const timer = setTimeout(() => {
        child.kill('SIGKILL');
        reject(new Error(`optn-match timed out after ${ENGINE_TIMEOUT_MS} ms`));
      }, ENGINE_TIMEOUT_MS);

      child.stdout.on('data', (chunk: Buffer) => stdout.push(chunk));
      child.stderr.on('data', (chunk: Buffer) => stderr.push(chunk));
      child.on('error', (error) => {
        clearTimeout(timer);
        reject(error);
      });
      child.on('close', (code) => {
        clearTimeout(timer);
        const text = Buffer.concat(stdout).toString('utf8');
        let parsed: unknown;
        try {
          parsed = JSON.parse(text);
        } catch {
          reject(
            new Error(
              `optn-match exited ${code} with unparseable output: ${Buffer.concat(stderr).toString('utf8') || text}`,
            ),
          );
          return;
        }
        if (code !== 0) {
          const message =
            typeof parsed === 'object' && parsed !== null && 'error' in parsed
              ? String((parsed as { error: unknown }).error)
              : `exit code ${code}`;
          reject(new Error(`optn-match rejected the batch: ${message}`));
          return;
        }
        resolve(parsed as EngineBatchResult);
      });
      child.stdin.end(JSON.stringify(input));
    });
  }
}

/** First existing candidate path, or null when the engine has not been built. */
export function findMatchEngineBinary(candidates: ReadonlyArray<string>): string | null {
  return candidates.find((candidate) => candidate && fs.existsSync(candidate)) ?? null;
}
