import fs from 'node:fs/promises';
import path from 'node:path';
import type {
  BatchRecord,
  MatchedContract,
  P2POffer,
  SeriesOrder,
} from '@optn-hedge/shared';

export interface StoredOfferRecord extends P2POffer {
  cancelToken: string;
}

/** Auction state per series: the oracle tick the current batch window opened at. */
export interface SeriesAuctionState {
  seriesId: string;
  oraclePublicKey: string;
  openOracleSequence: number;
  previousClearingPremiumBps: number | null;
  lastClearedAtMs: number | null;
}

/** Funding reliability per trader key (plan §3.3). */
export interface TraderReputation {
  publicKey: string;
  fundingsCompleted: number;
  fundingDefaults: number;
}

interface PersistedState {
  offers: StoredOfferRecord[];
  contracts: MatchedContract[];
  orders?: SeriesOrder[];
  batches?: BatchRecord[];
  seriesStates?: SeriesAuctionState[];
  nextOrderSeq?: number;
  reputations?: TraderReputation[];
}

/** Oldest batch transcripts are dropped beyond this count. */
const MAX_STORED_BATCHES = 5_000;

export class StateStore {
  private offers = new Map<string, StoredOfferRecord>();
  private contracts = new Map<string, MatchedContract>();
  private orders = new Map<string, SeriesOrder>();
  private batches: BatchRecord[] = [];
  private seriesStates = new Map<string, SeriesAuctionState>();
  private nextOrderSeq = 1;
  private reputations = new Map<string, TraderReputation>();
  private readonly filePath: string | null;
  private writeChain: Promise<void> = Promise.resolve();

  constructor(dataDir: string) {
    this.filePath =
      dataDir === ':memory:'
        ? null
        : path.join(path.resolve(dataDir), 'optn-hedge-state.json');
  }

  async init(): Promise<void> {
    if (!this.filePath) return;
    await fs.mkdir(path.dirname(this.filePath), { recursive: true });
    try {
      const raw = await fs.readFile(this.filePath, 'utf8');
      const parsed = JSON.parse(raw) as Partial<PersistedState>;
      for (const offer of parsed.offers ?? []) {
        this.offers.set(offer.id, offer);
      }
      for (const contract of parsed.contracts ?? []) {
        this.contracts.set(contract.contractAddress, contract);
      }
      for (const order of parsed.orders ?? []) {
        this.orders.set(order.id, order);
      }
      this.batches = parsed.batches ?? [];
      for (const state of parsed.seriesStates ?? []) {
        this.seriesStates.set(state.seriesId, state);
      }
      this.nextOrderSeq = parsed.nextOrderSeq ?? 1;
      for (const reputation of parsed.reputations ?? []) {
        this.reputations.set(reputation.publicKey, reputation);
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
        throw error;
      }
      await this.flush();
    }
  }

  private async flush(): Promise<void> {
    if (!this.filePath) return;
    const payload: PersistedState = {
      offers: Array.from(this.offers.values()),
      contracts: Array.from(this.contracts.values()),
      orders: Array.from(this.orders.values()),
      batches: this.batches,
      seriesStates: Array.from(this.seriesStates.values()),
      nextOrderSeq: this.nextOrderSeq,
      reputations: Array.from(this.reputations.values()),
    };
    const body = JSON.stringify(payload, null, 2);
    const tmpPath = `${this.filePath}.tmp`;
    this.writeChain = this.writeChain.then(async () => {
      await fs.writeFile(tmpPath, body, 'utf8');
      await fs.rename(tmpPath, this.filePath!);
    });
    await this.writeChain;
  }

  getOffers(): StoredOfferRecord[] {
    return Array.from(this.offers.values());
  }

  getOffer(id: string): StoredOfferRecord | undefined {
    return this.offers.get(id);
  }

  async saveOffer(offer: StoredOfferRecord): Promise<void> {
    this.offers.set(offer.id, offer);
    await this.flush();
  }

  getContracts(): MatchedContract[] {
    return Array.from(this.contracts.values());
  }

  getContract(address: string): MatchedContract | undefined {
    return this.contracts.get(address);
  }

  async saveContract(contract: MatchedContract): Promise<void> {
    this.contracts.set(contract.contractAddress, contract);
    await this.flush();
  }

  getOrders(): SeriesOrder[] {
    return Array.from(this.orders.values());
  }

  getOrder(id: string): SeriesOrder | undefined {
    return this.orders.get(id);
  }

  /** Allocates the next global arrival sequence (time priority across batches). */
  takeOrderSeq(): number {
    const seq = this.nextOrderSeq;
    this.nextOrderSeq += 1;
    return seq;
  }

  async saveOrders(orders: ReadonlyArray<SeriesOrder>): Promise<void> {
    for (const order of orders) this.orders.set(order.id, order);
    await this.flush();
  }

  getReputation(publicKey: string): TraderReputation {
    return (
      this.reputations.get(publicKey) ?? { publicKey, fundingsCompleted: 0, fundingDefaults: 0 }
    );
  }

  /** Records funding outcomes; persisted with the next flush. */
  recordFundingOutcome(publicKey: string, outcome: 'completed' | 'default'): void {
    const current = this.getReputation(publicKey);
    this.reputations.set(publicKey, {
      ...current,
      fundingsCompleted: current.fundingsCompleted + (outcome === 'completed' ? 1 : 0),
      fundingDefaults: current.fundingDefaults + (outcome === 'default' ? 1 : 0),
    });
  }

  getBatches(): BatchRecord[] {
    return this.batches;
  }

  getSeriesState(seriesId: string): SeriesAuctionState | undefined {
    return this.seriesStates.get(seriesId);
  }

  getSeriesStates(): SeriesAuctionState[] {
    return Array.from(this.seriesStates.values());
  }

  async saveSeriesState(state: SeriesAuctionState): Promise<void> {
    this.seriesStates.set(state.seriesId, state);
    await this.flush();
  }

  /** Persists one cleared batch atomically with its order, contract and series updates. */
  async commitBatch(args: {
    batch: BatchRecord | null;
    orders: ReadonlyArray<SeriesOrder>;
    contracts: ReadonlyArray<MatchedContract>;
    seriesState: SeriesAuctionState;
  }): Promise<void> {
    if (args.batch) {
      this.batches.push(args.batch);
      if (this.batches.length > MAX_STORED_BATCHES) {
        this.batches.splice(0, this.batches.length - MAX_STORED_BATCHES);
      }
    }
    for (const order of args.orders) this.orders.set(order.id, order);
    for (const contract of args.contracts) this.contracts.set(contract.contractAddress, contract);
    this.seriesStates.set(args.seriesState.seriesId, args.seriesState);
    await this.flush();
  }
}
