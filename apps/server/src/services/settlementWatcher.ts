import type { MatchedContract } from '@optn-hedge/shared';
import type { StateStore } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import type { OracleService } from './oracleService.js';

export class SettlementWatcher {
  private readonly store: StateStore;
  private readonly oracleService: OracleService;
  private readonly anyhedgeService: AnyHedgeService;
  private readonly onContractUpdated?: (contract: MatchedContract) => void;
  private timer: NodeJS.Timeout | null = null;

  constructor(args: {
    store: StateStore;
    oracleService: OracleService;
    anyhedgeService: AnyHedgeService;
    onContractUpdated?: (contract: MatchedContract) => void;
  }) {
    this.store = args.store;
    this.oracleService = args.oracleService;
    this.anyhedgeService = args.anyhedgeService;
    this.onContractUpdated = args.onContractUpdated;
  }

  async checkContract(contractAddress: string): Promise<MatchedContract> {
    const contract = this.store.getContract(contractAddress);
    if (!contract) {
      throw new Error(`Contract not found: ${contractAddress}`);
    }
    const tick = await this.oracleService.getOrFetchLatestTick(
      contract.oraclePublicKey,
    );
    const evaluation = await this.anyhedgeService.evaluateSettlement(
      contract,
      tick,
    );
    const nextStatus =
      evaluation.ready && contract.status === 'funded'
        ? 'settlement_ready'
        : contract.status;

    const updated: MatchedContract = {
      ...contract,
      status: nextStatus,
      settlementEvaluation: evaluation,
    };
    await this.store.saveContract(updated);
    this.onContractUpdated?.(updated);
    return updated;
  }

  async pollFundedContracts(): Promise<number> {
    const targets = this.store
      .getContracts()
      .filter((c) => c.status === 'funded');
    let checked = 0;
    for (const contract of targets) {
      try {
        await this.checkContract(contract.contractAddress);
        checked += 1;
      } catch {
        // Keep watching other contracts if one oracle/contract fails a cycle.
      }
    }
    return checked;
  }

  start(intervalMs: number): void {
    if (this.timer) return;
    this.timer = setInterval(() => {
      void this.pollFundedContracts().catch(() => undefined);
    }, intervalMs);
  }

  stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }
}
