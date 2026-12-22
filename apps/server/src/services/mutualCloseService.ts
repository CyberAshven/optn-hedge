import {
  type ContractSide,
  type MatchedContract,
  type MutualCloseKind,
  type MutualCloseState,
  type SubmitMutualCloseRequest,
} from '@optn-hedge/shared';
import { hexToBin } from '@bitauth/libauth';
import type { StateStore } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import type { ChainClient } from './chainClient.js';
import { findOtherCoin, settleCoin } from './contractCoins.js';
import {
  assembleMutualClose,
  extractWalletSignature,
  planMutualClose,
  verifyCloseSignature,
  type MutualClosePlan,
} from './mutualClose.js';
import type { OracleService } from './oracleService.js';
import type { SettlementWatcher } from './settlementWatcher.js';

const PRICE_PATTERN = /^[1-9][0-9]{0,15}$/;
const HEX_PATTERN = /^(?:[0-9a-f]{2})+$/i;

export interface MutualCloseServiceOptions {
  store: StateStore;
  chain: ChainClient;
  anyhedgeService: AnyHedgeService;
  oracleService: OracleService;
  settlementWatcher: SettlementWatcher;
  /** How long a proposal stays open for the counterparty to sign. */
  proposalWindowMs?: number;
  onContractUpdated?: (contract: MatchedContract) => void;
  now?: () => number;
}

export interface MutualClosePreview {
  kind: MutualCloseKind;
  settlementPrice?: string;
  shortPayoutSatoshis: string;
  longPayoutSatoshis: string;
  unsignedTransactionHex: string;
  walletConnectRequests: { short: string; long: string };
}

function sideKey(contract: MatchedContract, side: ContractSide): string {
  return side === 'short' ? contract.shortMutualRedeemPublicKey : contract.longMutualRedeemPublicKey;
}

function toPreview(plan: MutualClosePlan): MutualClosePreview {
  return {
    kind: plan.kind,
    settlementPrice: plan.settlementPrice?.toString(),
    shortPayoutSatoshis: plan.shortPayoutSatoshis.toString(),
    longPayoutSatoshis: plan.longPayoutSatoshis.toString(),
    unsignedTransactionHex: plan.unsignedTransactionHex,
    walletConnectRequests: plan.walletConnectRequests,
  };
}

/**
 * Mutual early close: one side proposes terms and signs, the other signs the
 * same transaction, then the server checks it with the BCH VM and broadcasts.
 * The covenant's mutualRedeem path accepts any transaction both keys sign, so
 * the server only ever builds the two standard closes (early maturation at an
 * agreed price, or refund) and pays exactly the contract's payout addresses.
 */
export class MutualCloseService {
  private readonly store: StateStore;
  private readonly chain: ChainClient;
  private readonly anyhedge: AnyHedgeService;
  private readonly oracleService: OracleService;
  private readonly settlementWatcher: SettlementWatcher;
  private readonly proposalWindowMs: number;
  private readonly onContractUpdated?: (contract: MatchedContract) => void;
  private readonly now: () => number;

  constructor(options: MutualCloseServiceOptions) {
    this.store = options.store;
    this.chain = options.chain;
    this.anyhedge = options.anyhedgeService;
    this.oracleService = options.oracleService;
    this.settlementWatcher = options.settlementWatcher;
    this.proposalWindowMs = options.proposalWindowMs ?? 30 * 60_000;
    this.onContractUpdated = options.onContractUpdated;
    this.now = options.now ?? Date.now;
  }

  private requireOpen(address: string): MatchedContract {
    const contract = this.store.getContract(address.trim());
    if (!contract) throw new Error(`Contract not found: ${address}`);
    if (contract.status !== 'funded' && contract.status !== 'settlement_ready') {
      throw new Error(`Contract is ${contract.status}; only a funded contract can be closed early.`);
    }
    return contract;
  }

  private async resolvePrice(
    contract: MatchedContract,
    kind: MutualCloseKind,
    settlementPrice?: string,
  ): Promise<bigint | undefined> {
    if (kind === 'refund') return undefined;
    if (settlementPrice !== undefined) {
      if (!PRICE_PATTERN.test(settlementPrice)) {
        throw new Error('settlementPrice must be a positive integer in oracle units.');
      }
      return BigInt(settlementPrice);
    }
    const tick = await this.oracleService.getOrFetchLatestTick(contract.oraclePublicKey);
    return BigInt(tick.priceValue);
  }

  private planFor(contract: MatchedContract, state: MutualCloseState): Promise<MutualClosePlan> {
    return planMutualClose(
      this.anyhedge,
      contract,
      state.kind,
      state.settlementPrice === undefined ? undefined : BigInt(state.settlementPrice),
    );
  }

  private isOpen(state: MutualCloseState | undefined): state is MutualCloseState {
    return state?.status === 'collecting_signatures' && state.expiresAtMs > this.now();
  }

  /** Terms and unsigned transaction for a close, without storing anything. */
  async preview(address: string, kind: MutualCloseKind, settlementPrice?: string): Promise<MutualClosePreview> {
    const contract = this.requireOpen(address);
    const price = await this.resolvePrice(contract, kind, settlementPrice);
    return toPreview(await planMutualClose(this.anyhedge, contract, kind, price));
  }

  private signatureFrom(
    plan: MutualClosePlan,
    contract: MatchedContract,
    req: SubmitMutualCloseRequest,
  ): Uint8Array {
    const publicKey = sideKey(contract, req.side);
    if (req.signedTransactionHex) {
      if (!HEX_PATTERN.test(req.signedTransactionHex.trim())) throw new Error('signedTransactionHex must be hex.');
      return extractWalletSignature(plan, req.signedTransactionHex, publicKey);
    }
    if (!req.signatureHex || !HEX_PATTERN.test(req.signatureHex.trim())) {
      throw new Error('Provide signatureHex or signedTransactionHex.');
    }
    const signature = hexToBin(req.signatureHex.trim());
    if (!verifyCloseSignature(plan, signature, publicKey)) {
      throw new Error(`Signature does not sign this close transaction with the ${req.side} key.`);
    }
    return signature;
  }

  /**
   * Proposes new terms (when `kind` is set) or signs the open proposal. When
   * both sides have signed, the close transaction is broadcast.
   */
  async submit(address: string, req: SubmitMutualCloseRequest): Promise<MatchedContract> {
    if (req.side !== 'short' && req.side !== 'long') throw new Error("side must be 'short' or 'long'.");
    const contract = this.requireOpen(address);
    const existing = this.isOpen(contract.mutualClose) ? contract.mutualClose : undefined;

    let state: MutualCloseState;
    let plan: MutualClosePlan;
    if (req.kind !== undefined) {
      if (req.kind !== 'early_maturation' && req.kind !== 'refund') {
        throw new Error("kind must be 'early_maturation' or 'refund'.");
      }
      const otherSigned = existing && (req.side === 'short' ? existing.longSigned : existing.shortSigned);
      if (otherSigned) {
        throw new Error(
          'The counterparty already signed a proposal; sign theirs (omit kind) or wait until it expires.',
        );
      }
      const price = await this.resolvePrice(contract, req.kind, req.settlementPrice);
      plan = await planMutualClose(this.anyhedge, contract, req.kind, price);
      const nowMs = this.now();
      state = {
        status: 'collecting_signatures',
        kind: plan.kind,
        settlementPrice: plan.settlementPrice?.toString(),
        shortPayoutSatoshis: plan.shortPayoutSatoshis.toString(),
        longPayoutSatoshis: plan.longPayoutSatoshis.toString(),
        unsignedTransactionHex: plan.unsignedTransactionHex,
        walletConnectRequests: plan.walletConnectRequests,
        proposedBy: req.side,
        proposedAtMs: nowMs,
        expiresAtMs: nowMs + this.proposalWindowMs,
        shortSigned: false,
        longSigned: false,
      };
    } else {
      if (!existing) throw new Error('There is no open close proposal to sign.');
      state = existing;
      plan = await this.planFor(contract, state);
      if (plan.unsignedTransactionHex !== state.unsignedTransactionHex) {
        throw new Error('Stored proposal no longer matches the contract; propose again.');
      }
    }

    const signatureHex = Buffer.from(this.signatureFrom(plan, contract, req)).toString('hex');
    state =
      req.side === 'short'
        ? { ...state, shortSigned: true, shortSignatureHex: signatureHex }
        : { ...state, longSigned: true, longSignatureHex: signatureHex };

    if (!state.shortSigned || !state.longSigned) {
      return this.save({ ...contract, mutualClose: state });
    }
    return this.broadcast(contract.contractAddress, state, plan);
  }

  private async broadcast(
    address: string,
    state: MutualCloseState,
    plan: MutualClosePlan,
  ): Promise<MatchedContract> {
    return this.settlementWatcher.withContractLock(address, async () => {
      const contract = this.requireOpen(address);
      let transactionHex: string;
      try {
        transactionHex = assembleMutualClose(
          plan,
          hexToBin(state.shortSignatureHex ?? ''),
          hexToBin(state.longSignatureHex ?? ''),
        );
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        return this.save({ ...contract, mutualClose: { ...state, status: 'failed', error: message } });
      }
      try {
        const next = await findOtherCoin(this.chain, contract);
        const txId = (await this.chain.sendRawTransaction(transactionHex)).toLowerCase();
        const closed: MatchedContract = {
          ...contract,
          mutualClose: { ...state, status: 'broadcast', txId, error: undefined },
        };
        const settlement = { settlementTxId: txId, settlementType: 'mutual' as const, settledAtMs: this.now() };
        return this.save(settleCoin(closed, settlement, next));
      } catch (error) {
        // Keep the proposal open: a broadcast can fail for transient reasons.
        const message = error instanceof Error ? error.message : String(error);
        await this.save({ ...contract, mutualClose: { ...state, error: `Broadcast failed: ${message}` } });
        throw new Error(`Broadcast failed: ${message}`);
      }
    });
  }

  private async save(contract: MatchedContract): Promise<MatchedContract> {
    await this.store.saveContract(contract);
    this.onContractUpdated?.(contract);
    return contract;
  }
}
