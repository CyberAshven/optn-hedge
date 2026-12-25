/// <reference types="vite/client" />
import type { Network } from './core/core';

/** A page that is told where chipnet runs comes from a server for mainnet itself. */
export const IS_FROM_MAINNET = Boolean(import.meta.env.VITE_CHIPNET_SERVER_URL);

export const NETWORK_NAMES: Record<Network, string> = { chipnet: 'Chipnet (test coins)', mainnet: 'Mainnet' };

/** The network that an address asks for, such as `?network=mainnet`. `null` when it leaves that to the server. */
export function wantedNetwork(search: string, isFromMainnet = IS_FROM_MAINNET): Network | null {
  const wanted = new URLSearchParams(search).get('network');
  if (wanted === 'chipnet' || wanted === 'mainnet') return wanted;
  return isFromMainnet ? 'mainnet' : null;
}

/**
 * Whether there is nothing here for the chosen network. `found` is the network of the server, once it has answered.
 * A page that comes from mainnet has a server for it, also while that one does not answer.
 */
export function isMissing(
  wanted: Network | null,
  found: Network | null,
  isAway: boolean,
  isFromMainnet = IS_FROM_MAINNET,
): boolean {
  if (found) return wanted !== null && wanted !== found;
  return wanted === 'mainnet' && isAway && !isFromMainnet;
}

/** The same page on another network. It loads anew there, so nothing from this one is left on the screen. */
export const addressOn = (network: Network, { pathname, hash }: Pick<Location, 'pathname' | 'hash'>): string =>
  `${pathname}?network=${network}${hash}`;

/** What the menu at the top is set to. Outside of a browser, as in a test, it is set to nothing. */
export const WANTED = wantedNetwork(typeof window === 'undefined' ? '' : window.location.search);

/** The name under which the browser keeps something. Wallets and orders of mainnet stay apart from those of chipnet. */
export const kept = (name: string, wanted = WANTED): string => (wanted === 'mainnet' ? `mainnet_${name}` : name);
