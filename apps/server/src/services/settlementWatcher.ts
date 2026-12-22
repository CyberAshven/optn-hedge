import type { MatchedContract } from '@optn-hedge/shared';
import type { StateStore } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import type { ChainClient } from './chainClient.js';
import { findOtherCoin, moveToCoin, settleCoin, spendsCoin } from './contractCoins.js';
import { expectedContractOutputSatoshis, verifyFundingTransaction } from './fundingVerifier.js';
import type { OracleService } from './oracleService.js';
import { parsePriceMessageHex } from './priceMessage.js';
import { scanForSettlement, type SettlementScanResult } from './settlementScanner.js';

const DEFAULT_SCAN_PAGE_SIZE = 50;
const MAX_SCAN_PAGES_PER_CHECK = 20;
const DEFAULT_FUNDING_WATCH_MS = 24 * 60 * 60 * 1000;
/** How long a settled contract is still checked for a second coin at its address. */
const SETTLED_WATCH_MS = 24 * 60 * 60 * 1000;

export interface SettlementWatcherOptions {
  store: StateStore;
  oracleService: OracleService;
  anyhedgeService: AnyHedgeService;
  /** Fulcrum/Electrum access. Without it funding is not verified on-chain and nothing is broadcast. */
  chain?: ChainClient | null;
  /** Broadcast the covenant payout as soon as a settlement message is found. */
  autoBroadcast?: boolean;
  /** How long an unfunded contract keeps being polled for its funding tx. */
  fundingWatchMs?: number;
  /** Price messages asked from the relay at once. */
  scanPageSize?: number;
  onContractUpdated?: (contract: MatchedContract) => void;
  now?: () => number;
}

export class SettlementWatcher {
  private readonly store: StateStore;
  private readonly oracleService: OracleService;
  private readonly anyhedgeService: AnyHedgeService;
  private readonly chain: ChainClient | null;
  private readonly autoBroadcast: boolean;
  private readonly fundingWatchMs: number;
  private readonly scanPageSize: number;
  private readonly onContractUpdated?: (contract: MatchedContract) => void;
  private readonly now: () => number;
  private readonly inFlight = new Set<string>();
  private timer: NodeJS.Timeout | null = null;
  private polling = false;

  constructor(args: SettlementWatcherOptions) {
    this.store = args.store;
    this.oracleService = args.oracleService;
    this.anyhedgeService = args.anyhedgeService;
    this.chain = args.chain ?? null;
    this.autoBroadcast = args.autoBroadcast ?? false;
    this.fundingWatchMs = args.fundingWatchMs ?? DEFAULT_FUNDING_WATCH_MS;
    this.scanPageSize = args.scanPageSize ?? DEFAULT_SCAN_PAGE_SIZE;
    this.onContractUpdated = args.onContractUpdated;
    this.now = args.now ?? Date.now;
  }

  get hasChain(): boolean {
    return this.chain !== null;
  }

  private requireContract(contractAddress: string): MatchedContract {
    const contract = this.store.getContract(contractAddress.trim());
    if (!contract) {
      throw new Error(`Contract not found: ${contractAddress}`);
    }
    return contract;
  }

  private async save(updated: MatchedContract): Promise<MatchedContract> {
    // The offer book voids a contract whose funding vanished; a check that started earlier must not undo that.
    const stored = this.store.getContract(updated.contractAddress);
    if (stored?.status === 'voided') return stored;
    await this.store.saveContract(updated);
    this.onContractUpdated?.(updated);
    return updated;
  }

  /** Serialises work per contract so a poll and an API call never double-broadcast. */
  private async exclusive<T>(contractAddress: string, work: () => Promise<T>): Promise<T> {
    if (this.inFlight.has(contractAddress)) {
      throw new Error(`Contract ${contractAddress} is already being processed.`);
    }
    this.inFlight.add(contractAddress);
    try {
      return await work();
    } finally {
      this.inFlight.delete(contractAddress);
    }
  }

  /**
   * Looks up the contract address on-chain and marks the contract funded when
   * a funding tx pays the exact contract amount plus every settlement fee
   * output. `fundingTxIdHint` restricts the search to one transaction.
   */
  async verifyFunding(
    contractAddress: string,
    fundingTxIdHint?: string,
  ): Promise<MatchedContract> {
    if (!this.chain) {
      throw new Error('On-chain funding verification is not configured.');
    }
    const chain = this.chain;
    const contract = this.requireContract(contractAddress);
    if (contract.status !== 'awaiting_funding') {
      return contract;
    }

    const hint = fundingTxIdHint?.trim().toLowerCase();
    const expected = expectedContractOutputSatoshis(contract);
    const utxos = (await chain.getUtxos(contract.contractAddress)).filter(
      (utxo) => !hint || utxo.txid.toLowerCase() === hint,
    );
    if (utxos.length === 0) {
      return contract;
    }

    let issue = '';
    for (const utxo of utxos) {
      if (utxo.satoshis !== expected) {
        issue = `UTXO ${utxo.txid}:${utxo.vout} holds ${utxo.satoshis} sats; expected exactly ${expected}.`;
        continue;
      }
      const verification = verifyFundingTransaction(
        await chain.getRawTransaction(utxo.txid),
        contract,
      );
      if (!verification.ok) {
        issue = `Funding tx ${utxo.txid} rejected: ${verification.reason}`;
        continue;
      }
      if (verification.fundingOutputIndex !== utxo.vout) {
        issue = `Funding tx ${utxo.txid} contract output index mismatch.`;
        continue;
      }
      return this.save({
        ...contract,
        status: 'funded',
        fundingTxId: utxo.txid.toLowerCase(),
        fundingOutputIndex: utxo.vout,
        fundingSatoshis: utxo.satoshis.toString(),
        fundingHeight: Math.max(0, utxo.height),
        fundingVerifiedAtMs: this.now(),
        fundingIssue: undefined,
      });
    }

    if (issue && issue !== contract.fundingIssue) {
      return this.save({ ...contract, fundingIssue: issue });
    }
    return contract;
  }

  private async scan(contract: MatchedContract): Promise<SettlementScanResult> {
    let cursor =
      contract.settlementScanSequence ??
      parsePriceMessageHex(contract.startingOracleMessage).priceSequence;
    const window = {
      startTimestamp: BigInt(contract.startTimestamp),
      maturityTimestamp: BigInt(contract.maturityTimestamp),
      lowLiquidationPrice: BigInt(contract.lowLiquidationPrice),
      highLiquidationPrice: BigInt(contract.highLiquidationPrice),
    };

    for (let page = 0; page < MAX_SCAN_PAGES_PER_CHECK; page += 1) {
      const messages = await this.oracleService.getPriceMessagesFrom(
        contract.oraclePublicKey,
        cursor,
        this.scanPageSize,
      );
      const result = scanForSettlement(window, messages, cursor);
      if (result.kind !== 'none') return result;
      const advanced = result.nextCursorSequence > cursor;
      cursor = result.nextCursorSequence;
      if (!advanced || messages.length < this.scanPageSize) break;
    }
    return { kind: 'none', nextCursorSequence: cursor };
  }

  /**
   * One watcher step for a contract: verify funding while unfunded, then scan
   * oracle messages for the first valid settlement and, if enabled, broadcast.
   */
  async checkContract(contractAddress: string): Promise<MatchedContract> {
    const address = contractAddress.trim();
    return this.exclusive(address, async () => {
      let contract = this.requireContract(address);

      if (contract.status === 'awaiting_funding' && this.chain) {
        contract = await this.verifyFunding(address);
      }
      if (contract.status === 'settled') {
        const other = this.chain && (await findOtherCoin(this.chain, contract));
        if (other) contract = await this.save(moveToCoin(contract, other));
      }
      if (contract.status !== 'funded' && contract.status !== 'settlement_ready') {
        return contract;
      }

      const spender = await this.findSpendingTx(contract);
      if (spender) {
        return this.markSettledExternally(contract, spender);
      }

      const scan = await this.scan(contract);
      const evaluation = await this.anyhedgeService.evaluateSettlement(contract, scan);
      const next: MatchedContract = {
        ...contract,
        status: evaluation.ready ? 'settlement_ready' : contract.status,
        settlementScanSequence:
          scan.kind === 'none' ? scan.nextCursorSequence : scan.previous.priceSequence,
        settlementEvaluation: evaluation,
      };
      const saved = await this.save(next);

      if (saved.status === 'settlement_ready' && this.autoBroadcast && this.chain) {
        return this.broadcastSettlement(saved);
      }
      return saved;
    });
  }

  /**
   * Repeats `checkContract` until every coin of the contract settled or every price message the relay has was
   * read. One check reads a limited number of messages, which is less than a day of prices.
   */
  async checkUntilCaughtUp(
    contractAddress: string,
    onProgress?: (contract: MatchedContract) => void,
  ): Promise<MatchedContract> {
    let contract = await this.checkContract(contractAddress);
    while (contract.status === 'funded' || contract.status === 'settled') {
      const { status, settlementScanSequence, fundingTxId } = contract;
      if (status === 'funded') onProgress?.(contract);
      contract = await this.checkContract(contractAddress);
      if (
        contract.status === status &&
        contract.settlementScanSequence === settlementScanSequence &&
        contract.fundingTxId === fundingTxId
      ) {
        break;
      }
    }
    return contract;
  }

  /**
   * Runs `work` while no watcher step touches the contract, waiting briefly
   * for a running step to finish. Used by other broadcasters (mutual close).
   */
  async withContractLock<T>(contractAddress: string, work: () => Promise<T>): Promise<T> {
    const address = contractAddress.trim();
    for (let attempt = 0; attempt < 50 && this.inFlight.has(address); attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    return this.exclusive(address, work);
  }

  /** Broadcasts the payout for a settlement-ready contract (API trigger). */
  async settle(contractAddress: string): Promise<MatchedContract> {
    const address = contractAddress.trim();
    return this.exclusive(address, async () => {
      const contract = this.requireContract(address);
      if (contract.status !== 'settlement_ready') {
        throw new Error(`Contract is ${contract.status}, not settlement_ready.`);
      }
      if (!this.chain) {
        throw new Error('Settlement broadcast needs an Electrum/Fulcrum connection.');
      }
      return this.broadcastSettlement(contract);
    });
  }

  private async findSpendingTx(contract: MatchedContract): Promise<string | null> {
    if (!this.chain || !contract.fundingTxId || contract.fundingOutputIndex === undefined) {
      return null;
    }
    const utxos = await this.chain.getUtxos(contract.contractAddress);
    const stillUnspent = utxos.some(
      (utxo) =>
        utxo.txid.toLowerCase() === contract.fundingTxId &&
        utxo.vout === contract.fundingOutputIndex,
    );
    if (stillUnspent) return null;
    const coin = { txid: contract.fundingTxId, vout: contract.fundingOutputIndex };
    for (const { txid } of await this.chain.getHistory(contract.contractAddress)) {
      if (txid.toLowerCase() === coin.txid) continue;
      if (spendsCoin(await this.chain.getRawTransaction(txid), coin)) return txid.toLowerCase();
    }
    return null;
  }

  /** The contract UTXO was spent by another tx (mutual redemption or a third-party payout). */
  private async markSettledExternally(
    contract: MatchedContract,
    spendingTxId: string,
  ): Promise<MatchedContract> {
    const settlement = {
      settlementTxId: spendingTxId,
      settlementType: contract.mutualClose?.txId === spendingTxId ? ('mutual' as const) : ('external' as const),
      settledAtMs: this.now(),
    };
    return this.save(settleCoin(contract, settlement));
  }

  private async broadcastSettlement(contract: MatchedContract): Promise<MatchedContract> {
    const evaluation = contract.settlementEvaluation;
    if (!evaluation?.ready || evaluation.reason === 'pending') {
      throw new Error('Contract has no ready settlement evaluation.');
    }

    try {
      const spender = await this.findSpendingTx(contract);
      if (spender) {
        return this.markSettledExternally(contract, spender);
      }

      const payout = await this.anyhedgeService.settleContract(contract, evaluation);
      const settlement = {
        settlementTxId: payout.settlementTransactionHash.toLowerCase(),
        settlementType: evaluation.reason,
        settledAtMs: this.now(),
      };
      return this.save(settleCoin(contract, settlement));
    } catch (error) {
      return this.save({
        ...contract,
        settlementError: error instanceof Error ? error.message : String(error),
      });
    }
  }

  private isWatched(contract: MatchedContract): boolean {
    if (contract.status === 'funded' || contract.status === 'settlement_ready') {
      return true;
    }
    if (contract.status === 'settled') {
      return this.chain !== null && this.now() - (contract.settledAtMs ?? 0) < SETTLED_WATCH_MS;
    }
    return (
      contract.status === 'awaiting_funding' &&
      this.chain !== null &&
      this.now() - contract.createdAt < this.fundingWatchMs
    );
  }

  async pollOnce(): Promise<number> {
    if (this.polling) return 0;
    this.polling = true;
    let checked = 0;
    try {
      for (const contract of this.store.getContracts().filter((c) => this.isWatched(c))) {
        try {
          await this.checkContract(contract.contractAddress);
          checked += 1;
        } catch (error) {
          console.warn(
            `Settlement watcher skipped ${contract.contractAddress}:`,
            error instanceof Error ? error.message : error,
          );
        }
      }
    } finally {
      this.polling = false;
    }
    return checked;
  }

  start(intervalMs: number): void {
    if (this.timer) return;
    this.timer = setInterval(() => {
      void this.pollOnce();
    }, intervalMs);
  }

  stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }
}
