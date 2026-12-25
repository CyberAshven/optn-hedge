import type { Network } from '../core/core';
import { NETWORK_NAMES, addressOn } from '../network';

/** Stands in for all pages while the network that somebody chose has no server. It shows nothing of the other one. */
export function OtherNetworkPage({ wanted, place }: { wanted: Network; place: Pick<Location, 'pathname' | 'hash'> }) {
  const other = wanted === 'mainnet' ? 'chipnet' : 'mainnet';
  return (
    <div className="card other-network" role="status">
      <h2>{wanted === 'mainnet' ? 'Mainnet is not open yet' : 'There is no chipnet here'}</h2>
      {wanted === 'mainnet' ? (
        <>
          <p>
            There are no orders, offers or contracts with real coins, so this page shows none. As soon as a server for
            mainnet runs, they appear here by themselves.
          </p>
          <p className="muted">
            Everything can be tried on chipnet, the test network of Bitcoin Cash. Coins there are free and worth
            nothing.
          </p>
        </>
      ) : (
        <p>This site runs on mainnet, with real coins.</p>
      )}
      <a className="btn btn-primary" href={addressOn(other, place)}>
        Go to {NETWORK_NAMES[other]}
      </a>
    </div>
  );
}
