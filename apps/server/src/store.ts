import fs from 'node:fs';
import path from 'node:path';
import { backup as sqliteBackup, DatabaseSync } from 'node:sqlite';
import type {
  BatchRecord,
  MatchedContract,
  OnchainOffer,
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

/** Looks at the chain in a row that did not show a transaction which should be there. */
export interface Absence {
  sinceMs: number;
  looks: number;
}

/** The coin an offer sat on before an unconfirmed spend, kept to undo the spend if it never confirms. */
export interface PendingOfferSpend {
  txid: string;
  seenAtMs: number;
  absent?: Absence;
  contractAddress?: string;
  previous: { lots: number; txid: string; vout: number; satoshis: string; address: string };
}

export interface StoredOnchainOffer extends OnchainOffer {
  /** Unconfirmed spends, oldest first. */
  pendingSpends: PendingOfferSpend[];
  /** Transaction of the last coin seen in a block; an offer on that coin cannot disappear. */
  confirmedTxid?: string;
  /** Set while the chain does not show the offer's coin or any spend of it. */
  absent?: Absence;
}

/** Shape of the flat JSON file used before SQLite; imported once on first start. */
interface LegacyJsonState {
  offers?: StoredOfferRecord[];
  contracts?: MatchedContract[];
  orders?: SeriesOrder[];
  batches?: BatchRecord[];
  seriesStates?: SeriesAuctionState[];
  nextOrderSeq?: number;
  reputations?: TraderReputation[];
}

/** Batch transcripts kept in memory for the API. All batches stay in the database. */
export const MAX_STORED_BATCHES = 5_000;

export const DATABASE_FILE_NAME = 'optn-hedge.db';
export const LEGACY_JSON_FILE_NAME = 'optn-hedge-state.json';

const SCHEMA_VERSION = 2;

const SCHEMA_V1 = `
CREATE TABLE offers (
  id TEXT PRIMARY KEY,
  body TEXT NOT NULL
) STRICT;
CREATE TABLE contracts (
  address TEXT PRIMARY KEY,
  status TEXT NOT NULL,
  body TEXT NOT NULL
) STRICT;
CREATE INDEX contracts_status ON contracts (status);
CREATE TABLE orders (
  id TEXT PRIMARY KEY,
  body TEXT NOT NULL
) STRICT;
CREATE TABLE batches (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  body TEXT NOT NULL
) STRICT;
CREATE TABLE series_states (
  series_id TEXT PRIMARY KEY,
  body TEXT NOT NULL
) STRICT;
CREATE TABLE reputations (
  public_key TEXT PRIMARY KEY,
  fundings_completed INTEGER NOT NULL,
  funding_defaults INTEGER NOT NULL
) STRICT;
CREATE TABLE meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;
`;

const SCHEMA_V2 = `
CREATE TABLE onchain_offers (
  id TEXT PRIMARY KEY,
  status TEXT NOT NULL,
  body TEXT NOT NULL
) STRICT;
CREATE INDEX onchain_offers_status ON onchain_offers (status);
`;

/**
 * Server state in one SQLite database (WAL, synchronous=FULL).
 *
 * Reads are served from memory; every write goes to the database first, inside
 * a transaction, and only then to memory. A failed write therefore leaves both
 * the database and the in-memory view unchanged.
 */
export class StateStore {
  private offers = new Map<string, StoredOfferRecord>();
  private contracts = new Map<string, MatchedContract>();
  private orders = new Map<string, SeriesOrder>();
  private batches: BatchRecord[] = [];
  private seriesStates = new Map<string, SeriesAuctionState>();
  private onchainOffers = new Map<string, StoredOnchainOffer>();
  private nextOrderSeq = 1;
  private reputations = new Map<string, TraderReputation>();
  private readonly dirPath: string | null;
  private db: DatabaseSync | null = null;

  constructor(dataDir: string) {
    this.dirPath = dataDir === ':memory:' ? null : path.resolve(dataDir);
  }

  /** Path of the database file, or null for an in-memory store. */
  get databasePath(): string | null {
    return this.dirPath ? path.join(this.dirPath, DATABASE_FILE_NAME) : null;
  }

  async init(): Promise<void> {
    if (this.db) throw new Error('StateStore.init called twice.');
    if (this.dirPath) fs.mkdirSync(this.dirPath, { recursive: true });
    const db = new DatabaseSync(this.databasePath ?? ':memory:');
    this.db = db;
    if (this.dirPath) {
      db.exec('PRAGMA journal_mode = WAL;');
    }
    db.exec('PRAGMA synchronous = FULL; PRAGMA busy_timeout = 5000;');
    this.migrateSchema();
    this.importLegacyJson();
    this.loadIntoMemory();
  }

  /** Flushes the WAL into the main file and closes the database. */
  close(): void {
    if (!this.db) return;
    if (this.dirPath) this.db.exec('PRAGMA wal_checkpoint(TRUNCATE);');
    this.db.close();
    this.db = null;
  }

  /** Writes a consistent copy of the live database to `destPath` (online backup). */
  async backupTo(destPath: string): Promise<void> {
    fs.mkdirSync(path.dirname(path.resolve(destPath)), { recursive: true });
    await sqliteBackup(this.database(), destPath);
  }

  private database(): DatabaseSync {
    if (!this.db) throw new Error('StateStore used before init().');
    return this.db;
  }

  private migrateSchema(): void {
    const db = this.database();
    const row = db.prepare('PRAGMA user_version').get() as { user_version: number };
    const version = row.user_version;
    if (version > SCHEMA_VERSION) {
      throw new Error(
        `Database schema version ${version} is newer than this server (${SCHEMA_VERSION}).`,
      );
    }
    if (version < SCHEMA_VERSION) {
      this.transaction(() => {
        if (version < 1) db.exec(SCHEMA_V1);
        if (version < 2) db.exec(SCHEMA_V2);
        db.exec(`PRAGMA user_version = ${SCHEMA_VERSION};`);
      });
    }
  }

  /**
   * One-time import of the pre-SQLite JSON file. Runs only on a database that
   * has never imported one; the file is renamed afterwards so it cannot be
   * imported twice.
   */
  private importLegacyJson(): void {
    if (!this.dirPath) return;
    const jsonPath = path.join(this.dirPath, LEGACY_JSON_FILE_NAME);
    if (!fs.existsSync(jsonPath)) return;
    const db = this.database();
    const done = db.prepare("SELECT value FROM meta WHERE key = 'legacy_json_imported'").get();
    if (done) return;
    const legacy = JSON.parse(fs.readFileSync(jsonPath, 'utf8')) as LegacyJsonState;
    this.transaction(() => {
      for (const offer of legacy.offers ?? []) this.writeOffer(offer);
      for (const contract of legacy.contracts ?? []) this.writeContract(contract);
      for (const order of legacy.orders ?? []) this.writeOrder(order);
      for (const batch of legacy.batches ?? []) this.writeBatch(batch);
      for (const state of legacy.seriesStates ?? []) this.writeSeriesState(state);
      for (const reputation of legacy.reputations ?? []) this.writeReputation(reputation);
      this.writeMeta('next_order_seq', String(legacy.nextOrderSeq ?? 1));
      this.writeMeta('legacy_json_imported', new Date().toISOString());
    });
    fs.renameSync(jsonPath, `${jsonPath}.imported`);
  }

  private loadIntoMemory(): void {
    const db = this.database();
    for (const row of db.prepare('SELECT body FROM offers').all()) {
      const offer = JSON.parse(String(row.body)) as StoredOfferRecord;
      this.offers.set(offer.id, offer);
    }
    for (const row of db.prepare('SELECT body FROM contracts').all()) {
      const contract = JSON.parse(String(row.body)) as MatchedContract;
      this.contracts.set(contract.contractAddress, contract);
    }
    for (const row of db.prepare('SELECT body FROM orders').all()) {
      const order = JSON.parse(String(row.body)) as SeriesOrder;
      this.orders.set(order.id, order);
    }
    for (const row of db.prepare('SELECT body FROM onchain_offers').all()) {
      const offer = JSON.parse(String(row.body)) as StoredOnchainOffer;
      this.onchainOffers.set(offer.id, offer);
    }
    this.batches = db
      .prepare('SELECT body FROM (SELECT seq, body FROM batches ORDER BY seq DESC LIMIT ?) ORDER BY seq')
      .all(MAX_STORED_BATCHES)
      .map((row) => JSON.parse(String(row.body)) as BatchRecord);
    for (const row of db.prepare('SELECT body FROM series_states').all()) {
      const state = JSON.parse(String(row.body)) as SeriesAuctionState;
      this.seriesStates.set(state.seriesId, state);
    }
    for (const row of db
      .prepare('SELECT public_key, fundings_completed, funding_defaults FROM reputations')
      .all()) {
      this.reputations.set(String(row.public_key), {
        publicKey: String(row.public_key),
        fundingsCompleted: Number(row.fundings_completed),
        fundingDefaults: Number(row.funding_defaults),
      });
    }
    const seq = db.prepare("SELECT value FROM meta WHERE key = 'next_order_seq'").get();
    this.nextOrderSeq = seq ? Number(seq.value) : 1;
  }

  /** Runs `work` in one IMMEDIATE transaction; rolls back and rethrows on any error. */
  private transaction(work: () => void): void {
    const db = this.database();
    db.exec('BEGIN IMMEDIATE');
    try {
      work();
      db.exec('COMMIT');
    } catch (error) {
      db.exec('ROLLBACK');
      throw error;
    }
  }

  private writeOffer(offer: StoredOfferRecord): void {
    this.database()
      .prepare('INSERT OR REPLACE INTO offers (id, body) VALUES (?, ?)')
      .run(offer.id, JSON.stringify(offer));
  }

  private writeContract(contract: MatchedContract): void {
    this.database()
      .prepare('INSERT OR REPLACE INTO contracts (address, status, body) VALUES (?, ?, ?)')
      .run(contract.contractAddress, contract.status, JSON.stringify(contract));
  }

  private writeOrder(order: SeriesOrder): void {
    this.database()
      .prepare('INSERT OR REPLACE INTO orders (id, body) VALUES (?, ?)')
      .run(order.id, JSON.stringify(order));
  }

  private writeBatch(batch: BatchRecord): void {
    this.database()
      .prepare('INSERT INTO batches (body) VALUES (?)')
      .run(JSON.stringify(batch));
  }

  private writeSeriesState(state: SeriesAuctionState): void {
    this.database()
      .prepare('INSERT OR REPLACE INTO series_states (series_id, body) VALUES (?, ?)')
      .run(state.seriesId, JSON.stringify(state));
  }

  private writeReputation(reputation: TraderReputation): void {
    this.database()
      .prepare(
        'INSERT OR REPLACE INTO reputations (public_key, fundings_completed, funding_defaults) VALUES (?, ?, ?)',
      )
      .run(reputation.publicKey, reputation.fundingsCompleted, reputation.fundingDefaults);
  }

  private writeMeta(key: string, value: string): void {
    this.database()
      .prepare('INSERT OR REPLACE INTO meta (key, value) VALUES (?, ?)')
      .run(key, value);
  }

  getOffers(): StoredOfferRecord[] {
    return Array.from(this.offers.values());
  }

  getOffer(id: string): StoredOfferRecord | undefined {
    return this.offers.get(id);
  }

  async saveOffer(offer: StoredOfferRecord): Promise<void> {
    this.transaction(() => this.writeOffer(offer));
    this.offers.set(offer.id, offer);
  }

  getContracts(): MatchedContract[] {
    return Array.from(this.contracts.values());
  }

  getContract(address: string): MatchedContract | undefined {
    return this.contracts.get(address);
  }

  async saveContract(contract: MatchedContract): Promise<void> {
    this.transaction(() => this.writeContract(contract));
    this.contracts.set(contract.contractAddress, contract);
  }

  getOrders(): SeriesOrder[] {
    return Array.from(this.orders.values());
  }

  getOrder(id: string): SeriesOrder | undefined {
    return this.orders.get(id);
  }

  /**
   * Allocates the next global arrival sequence (time priority across batches).
   * Persisted before it is returned, so a restart never hands out a number twice.
   */
  takeOrderSeq(): number {
    const seq = this.nextOrderSeq;
    this.transaction(() => this.writeMeta('next_order_seq', String(seq + 1)));
    this.nextOrderSeq = seq + 1;
    return seq;
  }

  async saveOrders(orders: ReadonlyArray<SeriesOrder>): Promise<void> {
    this.transaction(() => {
      for (const order of orders) this.writeOrder(order);
    });
    for (const order of orders) this.orders.set(order.id, order);
  }

  getOnchainOffers(): StoredOnchainOffer[] {
    return Array.from(this.onchainOffers.values());
  }

  getOnchainOffer(id: string): StoredOnchainOffer | undefined {
    return this.onchainOffers.get(id);
  }

  /** Persists offer changes together with the contracts a fill created or voided. */
  async saveOnchainOffers(
    offers: ReadonlyArray<StoredOnchainOffer>,
    contracts: ReadonlyArray<MatchedContract> = [],
  ): Promise<void> {
    this.transaction(() => {
      for (const offer of offers) {
        this.database()
          .prepare('INSERT OR REPLACE INTO onchain_offers (id, status, body) VALUES (?, ?, ?)')
          .run(offer.id, offer.status, JSON.stringify(offer));
      }
      for (const contract of contracts) this.writeContract(contract);
    });
    for (const offer of offers) this.onchainOffers.set(offer.id, offer);
    for (const contract of contracts) this.contracts.set(contract.contractAddress, contract);
  }

  getReputation(publicKey: string): TraderReputation {
    return (
      this.reputations.get(publicKey) ?? { publicKey, fundingsCompleted: 0, fundingDefaults: 0 }
    );
  }

  /** Records a funding outcome for a trader key; written immediately. */
  recordFundingOutcome(publicKey: string, outcome: 'completed' | 'default'): void {
    const current = this.getReputation(publicKey);
    const next: TraderReputation = {
      ...current,
      fundingsCompleted: current.fundingsCompleted + (outcome === 'completed' ? 1 : 0),
      fundingDefaults: current.fundingDefaults + (outcome === 'default' ? 1 : 0),
    };
    this.transaction(() => this.writeReputation(next));
    this.reputations.set(publicKey, next);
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
    this.transaction(() => this.writeSeriesState(state));
    this.seriesStates.set(state.seriesId, state);
  }

  /** Persists one cleared batch atomically with its order, contract and series updates. */
  async commitBatch(args: {
    batch: BatchRecord | null;
    orders: ReadonlyArray<SeriesOrder>;
    contracts: ReadonlyArray<MatchedContract>;
    seriesState: SeriesAuctionState;
  }): Promise<void> {
    this.transaction(() => {
      if (args.batch) this.writeBatch(args.batch);
      for (const order of args.orders) this.writeOrder(order);
      for (const contract of args.contracts) this.writeContract(contract);
      this.writeSeriesState(args.seriesState);
    });
    if (args.batch) {
      this.batches.push(args.batch);
      if (this.batches.length > MAX_STORED_BATCHES) {
        this.batches.splice(0, this.batches.length - MAX_STORED_BATCHES);
      }
    }
    for (const order of args.orders) this.orders.set(order.id, order);
    for (const contract of args.contracts) this.contracts.set(contract.contractAddress, contract);
    this.seriesStates.set(args.seriesState.seriesId, args.seriesState);
  }
}
