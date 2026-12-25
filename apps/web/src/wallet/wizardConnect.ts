import {
  CashAddressType,
  binToHex,
  encodeCashAddress,
  hash160,
} from '@bitauth/libauth';
import type { DappConnectionManager } from '@wizardconnect/dapp';
import { kept } from '../network';
import { fileOfPage } from '../server';
import { relayContractFields } from './relaySourceOutput';
import type { DappRelayResult } from '@wizardconnect/core';

/** Riften Labs relay used by WizardConnect wallets (Paytaca, Selene). */
const RELAY_URL = 'wss://relay.riften.net:443';
const SESSION_KEY = kept('optn-hedge-wizardconnect');
/** How long a request waits for the wallet, so a lost one does not leave the page waiting for good. */
const WALLET_ANSWER_TIMEOUT_MS = 5 * 60_000;
/** Wallet addresses scanned for coins per chain (receive, change). */
export const ADDRESS_SCAN = { receive: 20, change: 10 } as const;

export type HdPathName = 'receive' | 'change';

export interface WalletAddress {
  path: HdPathName;
  index: number;
  publicKeyHex: string;
  address: string;
}

export interface WalletStatus {
  state: 'disconnected' | 'pairing' | 'resuming' | 'connected';
  uri?: string;
  qrUri?: string;
  walletName?: string;
  error?: string;
}

type Listener = (status: WalletStatus) => void;

export function p2pkhAddress(publicKey: Uint8Array, prefix: 'bitcoincash' | 'bchtest'): string {
  const encoded = encodeCashAddress({ prefix, type: CashAddressType.p2pkh, payload: hash160(publicKey) });
  if (typeof encoded === 'string') throw new Error(encoded);
  return encoded.address;
}

/**
 * One WizardConnect dapp session. The wallet shares xpubs for its receive
 * and change chains, so keys and addresses are derived here; the wallet
 * only ever signs transactions. The library is loaded on first use.
 */
export class WizardConnectWallet {
  private manager: DappConnectionManager | null = null;
  private relay: DappRelayResult | null = null;
  private readyHandled = false;
  private listeners = new Set<Listener>();
  status: WalletStatus = { state: 'disconnected' };

  constructor(private readonly prefix: 'bitcoincash' | 'bchtest') {}

  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    listener(this.status);
    return () => this.listeners.delete(listener);
  }

  private setStatus(next: WalletStatus): void {
    this.status = next;
    for (const listener of this.listeners) listener(next);
  }

  private async startRelay(
    existingCredentials?: { privateKey: string; secret: string; walletPublicKey: string },
  ): Promise<DappRelayResult> {
    const [{ initiateDappRelay }, { DappConnectionManager }] = await Promise.all([
      import('@wizardconnect/core'),
      import('@wizardconnect/dapp'),
    ]);
    this.readyHandled = false;
    const logo = new URL(fileOfPage('optn-hedge-logo.svg'), location.origin).href;
    const manager = new DappConnectionManager('OPTN Hedge', logo, {
      session: { key: SESSION_KEY },
    });
    const relay = initiateDappRelay(
      (payload) => manager.updateConnection(payload.client, payload.status),
      { explicitRelayUrls: [RELAY_URL], ...(existingCredentials ? { existingCredentials } : {}) },
    );
    manager.attachRelay(relay);
    manager.on('walletready', (message) => {
      void this.onReady(message.wallet_name);
    });
    manager.on('disconnect', () => {
      void this.disconnect(false);
    });
    this.manager = manager;
    this.relay = relay;
    return relay;
  }

  /** Starts a new pairing; show `qrUri` as a QR code or open `uri` in the wallet. */
  async connect(): Promise<void> {
    await this.stop();
    const { clearSession } = await import('@wizardconnect/dapp');
    clearSession(SESSION_KEY);
    const relay = await this.startRelay();
    this.setStatus({ state: 'pairing', uri: relay.uri, qrUri: relay.qrUri ?? relay.uri });
  }

  /** Reconnects a stored session, if any. */
  async resume(): Promise<boolean> {
    const { loadSession, clearSession } = await import('@wizardconnect/dapp');
    const session = loadSession(SESSION_KEY);
    if (!session?.privateKey || !session.secret || !session.walletPublicKey) return false;
    try {
      await this.startRelay({
        privateKey: session.privateKey,
        secret: session.secret,
        walletPublicKey: session.walletPublicKey,
      });
      if (session.paths) this.manager?.restoreSessionPaths(session.paths);
      this.setStatus({ state: 'resuming', walletName: session.walletName ?? 'wallet' });
      if (this.manager?.getPubkey(0, 0n)) this.markConnected(session.walletName ?? 'wallet');
      return true;
    } catch {
      clearSession(SESSION_KEY);
      return false;
    }
  }

  private async onReady(walletName: string): Promise<void> {
    if (this.readyHandled || !this.manager) return;
    const paths = this.manager.getSessionPaths();
    const testnetKey = paths.some((p) => /^tpub/.test(String(p.xpub)));
    if (this.prefix === 'bitcoincash' && testnetKey) {
      await this.disconnect(true, 'This wallet is on a test network; switch it to mainnet.');
      return;
    }
    if (!this.manager.getPubkey(0, 0n)) {
      // Some wallets send wallet_ready twice and the first one has no receive xpub.
      return;
    }
    this.readyHandled = true;
    this.markConnected(walletName || this.manager.walletName || 'wallet');
  }

  private markConnected(walletName: string): void {
    this.setStatus({ state: 'connected', walletName });
  }

  get connected(): boolean {
    return this.status.state === 'connected';
  }

  private requireManager(): DappConnectionManager {
    if (!this.manager || !this.connected) throw new Error('Connect a wallet first.');
    return this.manager;
  }

  publicKey(path: HdPathName, index: number): Uint8Array {
    const key = this.requireManager().getPubkey(path === 'receive' ? 0 : 1, BigInt(index));
    if (!key) throw new Error(`The wallet did not share its ${path} keys.`);
    return key;
  }

  /** The wallet's main identity: receive address 0. */
  identity(): WalletAddress {
    return this.address('receive', 0);
  }

  address(path: HdPathName, index: number): WalletAddress {
    const key = this.publicKey(path, index);
    return { path, index, publicKeyHex: binToHex(key), address: p2pkhAddress(key, this.prefix) };
  }

  addresses(): WalletAddress[] {
    const manager = this.requireManager();
    const out: WalletAddress[] = [];
    for (const path of ['receive', 'change'] as const) {
      if (!manager.hasPath(path === 'receive' ? 0 : 1)) continue;
      for (let index = 0; index < ADDRESS_SCAN[path]; index += 1) {
        out.push(this.address(path, index));
      }
    }
    return out;
  }

  /**
   * Asks the wallet to sign. `sourceOutputs` are libauth objects aligned with
   * the inputs; `inputPaths` lists [inputIndex, path, addressIndex] for every
   * input the wallet must sign. Returns the signed tx hex (never broadcast).
   */
  async signTransaction(args: {
    transactionHex: string;
    sourceOutputs: ReadonlyArray<Record<string, unknown>>;
    inputPaths: Array<[number, HdPathName, number]>;
    userPrompt: string;
  }): Promise<string> {
    const manager = this.requireManager();
    const { sourceOutputToRelay } = await import('@wizardconnect/core/hdwalletv1-serialize');
    const abort = new AbortController();
    const timer = setTimeout(
      () => abort.abort('The wallet did not answer in 5 minutes. Open it, check that it is connected, and try again.'),
      WALLET_ANSWER_TIMEOUT_MS,
    );
    const response = await manager
      .signTransaction(
        {
          transaction: {
            transaction: args.transactionHex,
            sourceOutputs: args.sourceOutputs.map((so) => ({
              ...sourceOutputToRelay(so as unknown as Parameters<typeof sourceOutputToRelay>[0]),
              ...relayContractFields(so),
            })),
            broadcast: false,
            userPrompt: args.userPrompt,
          },
          inputPaths: args.inputPaths,
        },
        { signal: abort.signal },
      )
      .finally(() => clearTimeout(timer));
    if (response.error || !response.signedTransaction) {
      throw new Error(response.error ? `Wallet refused: ${response.error}` : 'The wallet did not sign.');
    }
    return response.signedTransaction;
  }

  private async stop(): Promise<void> {
    const manager = this.manager;
    const relay = this.relay;
    this.manager = null;
    this.relay = null;
    try {
      await manager?.destroy();
    } catch {
      // already stopped
    }
    try {
      relay?.cleanup();
    } catch {
      // already closed
    }
  }

  async disconnect(notifyWallet = true, error?: string): Promise<void> {
    if (notifyWallet) {
      try {
        await this.manager?.sendDisconnect('user disconnected');
      } catch {
        // best effort
      }
    }
    await this.stop();
    const { clearSession } = await import('@wizardconnect/dapp');
    clearSession(SESSION_KEY);
    this.setStatus({ state: 'disconnected', error });
  }
}
