import type { Network } from './core/core';

export const NETWORK_NAMES: Record<Network, string> = { chipnet: 'Chipnet (test coins)', mainnet: 'Mainnet' };

/** The network that an address asks for, such as `?network=mainnet`. `null` when it leaves that to the server. */
export function wantedNetwork(search: string): Network | null {
  const wanted = new URLSearchParams(search).get('network');
  return wanted === 'chipnet' || wanted === 'mainnet' ? wanted : null;
}

/** The same page on another network. It loads anew there, so nothing from this one is left on the screen. */
export const addressOn = (network: Network, { pathname, hash }: Pick<Location, 'pathname' | 'hash'>): string =>
  `${pathname}?network=${network}${hash}`;

/** What the menu at the top is set to. Outside of a browser, as in a test, it is set to nothing. */
export const WANTED = wantedNetwork(typeof window === 'undefined' ? '' : window.location.search);

/** The name under which the browser keeps something. Wallets and orders of mainnet stay apart from those of chipnet. */
export const kept = (name: string, wanted = WANTED): string => (wanted === 'mainnet' ? `mainnet_${name}` : name);
