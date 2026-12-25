import type { Network } from '../core/core';
import { NETWORK_NAMES, addressOn } from '../network';

interface OtherNetworkPageProps {
  wanted: Network;
  /** The page was told where mainnet is, so there can be contracts, and only this visitor does not reach them. */
  hasMainnet: boolean;
  place: Pick<Location, 'pathname' | 'hash'>;
}

/** Stands in for all pages while the network that somebody chose has no server. It shows nothing of the other one. */
export function OtherNetworkPage({ wanted, hasMainnet, place }: OtherNetworkPageProps) {
  const other = wanted === 'mainnet' ? 'chipnet' : 'mainnet';
  const mainnet = hasMainnet ? 'Mainnet does not answer' : 'Mainnet is not open yet';
  return (
    <div className="card other-network" role="status">
      <h2>{wanted === 'mainnet' ? mainnet : 'There is no chipnet here'}</h2>
      {wanted === 'mainnet' ? (
        <>
          {hasMainnet ? (
            <p>
              Its server is away, or it is not open to everybody yet. This page keeps trying. Open contracts stay on the
              chain as they are, and everything appears here by itself as soon as the server answers.
            </p>
          ) : (
            <p>
              There are no orders, offers or contracts with real coins, so this page shows none. As soon as a server for
              mainnet runs, they appear here by themselves.
            </p>
          )}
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
