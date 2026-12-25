import fs from 'node:fs';
import { sourceOutputToRelay } from '@wizardconnect/core/hdwalletv1-serialize';
import { relayContractFields } from '../../../apps/web/src/wallet/relaySourceOutput';
import { ADDRESS_SCAN, type WizardConnectWallet } from '../../../apps/web/src/wallet/wizardConnect';
import { SITE } from './common.mts';
import type { Wallet } from './wallet.mts';

// The code of the page runs here without a browser. It loads its core and asks its server with `fetch`.
const { fetch } = globalThis;
globalThis.fetch = async (url, init) => {
  const address = new URL(String(url), SITE);
  return address.protocol === 'file:' ? new Response(fs.readFileSync(address)) : fetch(address, init);
};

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
