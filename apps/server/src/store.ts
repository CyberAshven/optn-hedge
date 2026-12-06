import fs from 'node:fs/promises';
import path from 'node:path';
import type { MatchedContract, P2POffer } from '@optn-hedge/shared';

export interface StoredOfferRecord extends P2POffer {
  cancelToken: string;
}

interface PersistedState {
  offers: StoredOfferRecord[];
  contracts: MatchedContract[];
}

export class StateStore {
  private offers = new Map<string, StoredOfferRecord>();
  private contracts = new Map<string, MatchedContract>();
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
}
