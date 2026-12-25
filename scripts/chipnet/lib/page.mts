import fs from 'node:fs';
import { sourceOutputToRelay } from '@wizardconnect/core/hdwalletv1-serialize';
import { relayContractFields } from '../../../apps/web/src/wallet/relaySourceOutput';
import { ADDRESS_SCAN, type WizardConnectWallet } from '../../../apps/web/src/wallet/wizardConnect';
import { SITE, sleep } from './common.mts';
import type { Wallet } from './wallet.mts';

// The code of the page runs here without a browser. It loads its core and asks its server with `fetch`.
const { fetch } = globalThis;
globalThis.fetch = async (url, init) => {
  const address = new URL(String(url), SITE);
  if (address.protocol === 'file:') return new Response(fs.readFileSync(address));
  const canWait = (init?.method ?? 'GET') === 'GET';
  for (let tries = 1; ; tries += 1) {
    const answer = await fetch(address, init).catch((error: Error) => error);
    // The server is away for a moment when it is updated. A question can wait for that.
    if (canWait && tries < 40 && (answer instanceof Error || [502, 503, 504].includes(answer.status))) {
      await sleep(3_000);
      continue;
    }
    if (answer instanceof Error) throw answer;
    if (answer.status !== 429) return answer;
    // The server limits how much one address asks in a minute, and all of these wallets have the same one.
    const { retryAfterSeconds = 10 } = (await answer.json().catch(() => ({}))) as { retryAfterSeconds?: number };
    await sleep((retryAfterSeconds + Math.random() * 5) * 1000);
  }
};

const kept = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  value: {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  },
});

/** A test wallet as the page sees one that is connected. */
export function connected(wallet: Wallet): WizardConnectWallet {
  const address = (path: 'receive' | 'change', index: number) => ({
    path,
    index,
    publicKeyHex: Buffer.from(wallet.key(path, index).publicKey).toString('hex'),
    address: wallet.address(path, index),
  });
  const addresses = (['receive', 'change'] as const).flatMap((path) =>
    Array.from({ length: ADDRESS_SCAN[path] }, (_, index) => address(path, index)),
  );
  const session: Pick<WizardConnectWallet, 'addresses' | 'identity' | 'signTransaction'> = {
    addresses: () => addresses,
    identity: () => addresses[0],
    signTransaction: async ({ transactionHex, sourceOutputs, inputPaths, userPrompt }) =>
      wallet.sign({
        transaction: {
          transaction: transactionHex,
          sourceOutputs: sourceOutputs.map((output) => ({
            ...sourceOutputToRelay(output as unknown as Parameters<typeof sourceOutputToRelay>[0]),
            ...relayContractFields(output),
          })),
          userPrompt,
        },
        inputPaths,
      }),
  };
  return session as WizardConnectWallet;
}
