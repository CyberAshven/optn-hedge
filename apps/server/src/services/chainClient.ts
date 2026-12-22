import { binToHex, cashAddressToLockingBytecode, hashTransaction, hexToBin, sha256 } from '@bitauth/libauth';
import { ElectrumNetworkProvider, Network } from 'cashscript';
import {
  ClusterOrder,
  ElectrumCluster,
  type TransportScheme,
} from 'electrum-cash';

export type BchNetwork = 'mainnet' | 'chipnet';

export interface ChainUtxo {
  txid: string;
  vout: number;
  satoshis: bigint;
  /** 0 or negative while unconfirmed (Electrum protocol). */
  height: number;
  /** The coin carries a CashToken (cannot fund a contract). */
  hasToken?: boolean;
}

export interface ChainHistoryEntry {
  txid: string;
  height: number;
}

/** The chain reads and writes OPTN Hedge needs; backed by Fulcrum/Electrum. */
export interface ChainClient {
  getUtxos(address: string): Promise<ChainUtxo[]>;
  getHistory(address: string): Promise<ChainHistoryEntry[]>;
  getRawTransaction(txid: string): Promise<string>;
  getBlockHeight(): Promise<number>;
  /** Median time past of the tip: the clock that transaction locktimes are compared with. */
  getMedianTimePast(): Promise<number>;
  sendRawTransaction(transactionHex: string): Promise<string>;
}

export interface ElectrumServerSpec {
  host: string;
  port: number;
  scheme: TransportScheme;
}

const SCHEMES: ReadonlyArray<TransportScheme> = ['tcp', 'tcp_tls', 'ws', 'wss'];

/**
 * Parses `host:port[:scheme]`. Without a scheme, ports 50002/60002 are
 * TLS-over-TCP and everything else is secure WebSocket.
 */
export function parseElectrumServer(value: string): ElectrumServerSpec {
  const parts = value.trim().split(':');
  if (parts.length < 2 || parts.length > 3 || !parts[0]) {
    throw new Error(`Electrum server must be host:port[:scheme], got "${value}"`);
  }
  const port = Number.parseInt(parts[1], 10);
  if (!Number.isInteger(port) || port <= 0 || port > 65_535 || String(port) !== parts[1]) {
    throw new Error(`Invalid Electrum server port in "${value}"`);
  }
  let scheme: TransportScheme;
  if (parts[2]) {
    if (!SCHEMES.includes(parts[2] as TransportScheme)) {
      throw new Error(`Invalid Electrum transport "${parts[2]}" in "${value}"`);
    }
    scheme = parts[2] as TransportScheme;
  } else {
    scheme = port === 50002 || port === 60002 ? 'tcp_tls' : 'wss';
  }
  return { host: parts[0], port, scheme };
}

export function addressToElectrumScriptHash(address: string): string {
  const result = cashAddressToLockingBytecode(address);
  if (typeof result === 'string') {
    throw new Error(`Invalid CashAddress ${address}: ${result}`);
  }
  return binToHex(sha256.hash(result.bytecode).reverse());
}

/**
 * Builds the CashScript network provider used both by the AnyHedge library
 * (payout broadcast) and by `ElectrumChainClient`. With no servers listed,
 * CashScript's built-in server list for the network is used.
 */
export function createElectrumNetworkProvider(
  network: BchNetwork,
  servers: ReadonlyArray<string>,
): ElectrumNetworkProvider {
  const cashscriptNetwork = network === 'chipnet' ? Network.CHIPNET : Network.MAINNET;
  if (servers.length === 0) {
    return new ElectrumNetworkProvider(cashscriptNetwork);
  }
  const specs = servers.map(parseElectrumServer);
  const cluster = new ElectrumCluster(
    'OPTN Hedge',
    '1.4.1',
    1,
    specs.length,
    ClusterOrder.PRIORITY,
  );
  for (const spec of specs) {
    cluster.addServer(spec.host, spec.port, spec.scheme, false).catch((error: unknown) => {
      console.warn(`Electrum server ${spec.host}:${spec.port} rejected:`, error);
    });
  }
  return new ElectrumNetworkProvider(cashscriptNetwork, cluster);
}

interface ElectrumUnspent {
  tx_hash: string;
  tx_pos: number;
  value: number;
  height: number;
  token_data?: unknown;
}

const BLOCK_HEADER_HEX_LENGTH = 160;
const HEADER_TIME_BYTE_OFFSET = 68;
const MEDIAN_TIME_BLOCKS = 11;

/** Median timestamp of a run of raw block headers (hex, 80 bytes each). */
export function medianHeaderTime(headersHex: string): number {
  if (headersHex.length === 0 || headersHex.length % BLOCK_HEADER_HEX_LENGTH !== 0) {
    throw new Error('Block headers have an unexpected length.');
  }
  const bytes = hexToBin(headersHex);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const times: number[] = [];
  for (let offset = HEADER_TIME_BYTE_OFFSET; offset < bytes.length; offset += BLOCK_HEADER_HEX_LENGTH / 2) {
    times.push(view.getUint32(offset, true));
  }
  times.sort((a, b) => a - b);
  return times[Math.floor(times.length / 2)];
}

interface ElectrumHistoryItem {
  tx_hash: string;
  height: number;
}

export class ElectrumChainClient implements ChainClient {
  constructor(private readonly provider: ElectrumNetworkProvider) {}

  private async request<T>(method: string, ...params: (string | number | boolean)[]): Promise<T> {
    const result = await this.provider.performRequest(method, ...params);
    if (result instanceof Error) throw result;
    return result as T;
  }

  async getUtxos(address: string): Promise<ChainUtxo[]> {
    const items = await this.request<ElectrumUnspent[]>(
      'blockchain.scripthash.listunspent',
      addressToElectrumScriptHash(address),
      'include_tokens',
    );
    return items.map((item) => ({
      txid: item.tx_hash,
      vout: item.tx_pos,
      satoshis: BigInt(item.value),
      height: item.height,
      hasToken: item.token_data !== undefined && item.token_data !== null,
    }));
  }

  async getHistory(address: string): Promise<ChainHistoryEntry[]> {
    const items = await this.request<ElectrumHistoryItem[]>(
      'blockchain.scripthash.get_history',
      addressToElectrumScriptHash(address),
    );
    return items.map((item) => ({ txid: item.tx_hash, height: item.height }));
  }

  getRawTransaction(txid: string): Promise<string> {
    return this.provider.getRawTransaction(txid);
  }

  getBlockHeight(): Promise<number> {
    return this.provider.getBlockHeight();
  }

  async getMedianTimePast(): Promise<number> {
    const height = await this.getBlockHeight();
    const count = Math.min(MEDIAN_TIME_BLOCKS, height + 1);
    const result = await this.request<{ hex: string }>('blockchain.block.headers', height + 1 - count, count);
    return medianHeaderTime(result.hex);
  }

  async sendRawTransaction(transactionHex: string): Promise<string> {
    try {
      return await this.provider.sendRawTransaction(transactionHex);
    } catch (error) {
      // The node may have taken it although the answer got lost, or somebody sent it first. Then it is sent.
      const txid = hashTransaction(hexToBin(transactionHex));
      const known = await this.getRawTransaction(txid).catch(() => null);
      if (known === transactionHex.toLowerCase()) return txid;
      throw error;
    }
  }
}
