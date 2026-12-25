import type { Network } from '../core/core';

const EXPLORERS: Record<Network, string> = {
  mainnet: 'https://bchexplorer.cash/tx/',
  chipnet: 'https://chipnet.imaginary.cash/tx/',
};

/** A transaction, with a link to a site that shows what the chain says about it. */
export function TxLink({ txid, network, children }: { txid: string; network: Network; children?: string }) {
  return (
    <a
      className={children ? undefined : 'mono'}
      style={{ wordBreak: 'break-all' }}
      href={`${EXPLORERS[network]}${txid}`}
      target="_blank"
      rel="noreferrer"
    >
      {children ?? txid}
    </a>
  );
}
