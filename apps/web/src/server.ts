/// <reference types="vite/client" />
import type { Network } from './core/core';
import { WANTED } from './network';

/** The server for the chosen network: the one named for it, or else the usual one. Empty is the host of the page. */
export const serverFor = (wanted: Network | null, usual = '', named: Partial<Record<Network, string>> = {}): string =>
  (wanted && named[wanted]) || usual;

/** All of them can be named when the page is built. None has to run yet. */
export const SERVER = serverFor(WANTED, import.meta.env.VITE_SERVER_URL, {
  mainnet: import.meta.env.VITE_MAINNET_SERVER_URL,
  chipnet: import.meta.env.VITE_CHIPNET_SERVER_URL,
});

/** The address of a file that comes with the page, which does not have to be at the top of its host. */
export const fileOfPage = (name: string): string => `${import.meta.env.BASE_URL}${name}`;

/** How long the page waits before it asks again. */
export const RETRY_MS = 5_000;

export interface ServerEvents<Health> {
  /** The server answers: at the start, and again after every break. */
  here: (health: Health) => void;
  /** The server does not answer. */
  away: () => void;
  message: (text: string) => void;
}

/** Stays in touch with the server, also when it is gone for a while. Ends when the returned function is called. */
export function followServer<Health>(ask: () => Promise<Health>, on: ServerEvents<Health>): () => void {
  let socket: WebSocket | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let ended = false;
  const again = (): void => {
    if (!ended) timer = setTimeout(() => void connect(), RETRY_MS);
  };
  const connect = async (): Promise<void> => {
    const health = await ask().catch(() => null);
    if (ended) return;
    if (health === null) {
      on.away();
      again();
      return;
    }
    on.here(health);
    socket = new WebSocket(`${(SERVER || location.origin).replace(/^http/, 'ws')}/ws`);
    socket.onmessage = ({ data }) => on.message(String(data));
    socket.onclose = again;
  };
  void connect();
  return () => {
    ended = true;
    clearTimeout(timer);
    socket?.close();
  };
}
