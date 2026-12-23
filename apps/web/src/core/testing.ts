import fs from 'node:fs';
import type { Output, TransactionCommon } from '@bitauth/libauth';
import { createVirtualMachineBch2026 } from 'libauth-vm';

const vm = createVirtualMachineBch2026(true);

export interface Artifact {
  debug: { requires: Array<{ ip: number; message?: string }> };
}

/** A contract as `contracts/build.mjs` compiled it. */
export function artifactOf(contract: string): Artifact {
  const url = new URL(`../../../../contracts/${contract}.artifact.json`, import.meta.url);
  return JSON.parse(fs.readFileSync(url, 'utf8')) as Artifact;
}

export interface Spend {
  transaction: TransactionCommon;
  sourceOutputs: Output[];
}

/** Runs one input: 'ok', or the message of the `require` that failed (or the VM's own error). */
export function runInput({ transaction, sourceOutputs }: Spend, artifact: Artifact, inputIndex: number): string {
  const states = vm.debug({ inputIndex, sourceOutputs, transaction } as never) as Array<{ ip: number; error?: string }>;
  const verdict = vm.stateSuccess(states[states.length - 1] as never);
  if (verdict === true) return 'ok';
  const { requires } = artifact.debug;
  const failed = states.find((state) => state.error !== undefined);
  // A contract with one function leaves its last check on the stack.
  if (!failed) return requires[requires.length - 1].message ?? String(verdict);
  // The state that carries the error has already moved past the failing instruction.
  const named = requires.find((entry) => entry.message && (entry.ip === failed.ip - 1 || entry.ip === failed.ip));
  return named?.message ?? String(verdict);
}

/** The whole transaction: every script, every signature, token rules and standardness. */
export const verify = (spend: Spend) => vm.verify(spend as never);
