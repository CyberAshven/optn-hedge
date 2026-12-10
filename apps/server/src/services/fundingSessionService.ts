import { cashAddressToLockingBytecode, decodeTransaction, hexToBin } from '@bitauth/libauth';
import {
  fundingInputsSigningDigest,
  type ContractSide,
  type FundingSessionState,
  type FundingSideState,
  type MatchedContract,
  type SubmitFundingInputsRequest,
  type SubmitFundingSignatureRequest,
} from '@optn-hedge/shared';
import type { StateStore } from '../store.js';
import type { BchNetwork, ChainClient } from './chainClient.js';
import {
  mergeSignedFunding,
  planFunding,
  resolveFundingInputs,
  toWalletConnectJson,
  type FundingParty,
  type FundingPlan,
} from './fundingCoordinator.js';
import type { OracleService } from './oracleService.js';
import type { SettlementWatcher } from './settlementWatcher.js';
import { authorize } from './proofs.js';

const OUTPOINT_PATTERN = /^([0-9a-f]{64}):(0|[1-9][0-9]{0,9})$/;

export interface FundingSessionOptions {
  store: StateStore;
  chain: ChainClient;
  oracleService: OracleService;
  settlementWatcher: SettlementWatcher;
  network: BchNetwork;
  /** Time from contract creation for both sides to submit inputs. */
  inputsWindowMs?: number;
  /** Time from the unsigned tx being ready for both sides to sign (plan §3.3: short). */
  signingWindowMs?: number;
  /** Refuse to broadcast if the oracle price moved more than this since the start price. */
  maxPriceMoveBps?: number;
  feeRateSatsPerByte?: bigint;
  /** Called when a contract is voided, so the batch auction can re-queue the honest side. */
  onVoided?: (contract: MatchedContract, defaultedSides: ContractSide[]) => Promise<void>;
  onContractUpdated?: (contract: MatchedContract) => void;
  now?: () => number;
}

/** Premium in sats with the coordinator's sign: positive = short pays long. */
export function premiumShortPaysLong(contract: MatchedContract): bigint {
  const raw = BigInt(contract.makerPremiumSatoshis);
  return contract.takerSide === 'short' ? raw : -raw;
}

function sideMutualRedeemKey(contract: MatchedContract, side: ContractSide): string {
  return side === 'short' ? contract.shortMutualRedeemPublicKey : contract.longMutualRedeemPublicKey;
}

function toParty(state: FundingSideState): FundingParty {
  return {
    changeAddress: state.changeAddress,
    inputs: state.inputs.map((input) => ({
      txid: input.txid,
      vout: input.vout,
      satoshis: BigInt(input.satoshis),
      lockingBytecodeHex: input.lockingBytecodeHex,
    })),
  };
}

export class FundingSessionService {
  private readonly store: StateStore;
  private readonly chain: ChainClient;
  private readonly oracleService: OracleService;
  private readonly settlementWatcher: SettlementWatcher;
  private readonly network: BchNetwork;
  private readonly inputsWindowMs: number;
  private readonly signingWindowMs: number;
  private readonly maxPriceMoveBps: number;
  private readonly feeRateSatsPerByte: bigint;
  private readonly onVoided?: FundingSessionOptions['onVoided'];
  private readonly onContractUpdated?: FundingSessionOptions['onContractUpdated'];
  private readonly now: () => number;
  private readonly busy = new Set<string>();

  constructor(options: FundingSessionOptions) {
    this.store = options.store;
    this.chain = options.chain;
    this.oracleService = options.oracleService;
    this.settlementWatcher = options.settlementWatcher;
    this.network = options.network;
    this.inputsWindowMs = options.inputsWindowMs ?? 10 * 60_000;
    this.signingWindowMs = options.signingWindowMs ?? 120_000;
    this.maxPriceMoveBps = options.maxPriceMoveBps ?? 100;
    this.feeRateSatsPerByte = options.feeRateSatsPerByte ?? 1n;
    this.onVoided = options.onVoided;
    this.onContractUpdated = options.onContractUpdated;
    this.now = options.now ?? Date.now;
  }

  private get addressPrefix(): 'bitcoincash' | 'bchtest' {
    return this.network === 'chipnet' ? 'bchtest' : 'bitcoincash';
  }

  private async exclusive<T>(address: string, work: () => Promise<T>): Promise<T> {
    if (this.busy.has(address)) throw new Error('Funding for this contract is being processed.');
    this.busy.add(address);
    try {
      return await work();
    } finally {
      this.busy.delete(address);
    }
  }

  private async save(contract: MatchedContract): Promise<MatchedContract> {
    await this.store.saveContract(contract);
    this.onContractUpdated?.(contract);
    return contract;
  }

  private openSession(contract: MatchedContract): FundingSessionState {
    return (
      contract.fundingSession ?? {
        status: 'collecting_inputs',
        inputsDeadlineMs: contract.createdAt + this.inputsWindowMs,
      }
    );
  }

  private requireFundable(address: string): MatchedContract {
    const contract = this.store.getContract(address.trim());
    if (!contract) throw new Error(`Contract not found: ${address}`);
    if (contract.status !== 'awaiting_funding') {
      throw new Error(`Contract is ${contract.status}; funding is closed.`);
    }
    return contract;
  }

  private plan(contract: MatchedContract, session: FundingSessionState): FundingPlan {
    if (!session.short || !session.long) throw new Error('Both sides must submit inputs first.');
    return planFunding({
      contract,
      premiumSatoshis: premiumShortPaysLong(contract),
      short: toParty(session.short),
      long: toParty(session.long),
      feeRateSatsPerByte: this.feeRateSatsPerByte,
    });
  }

  /** A side commits the coins and change address its wallet will sign with. */
  async submitInputs(address: string, req: SubmitFundingInputsRequest): Promise<MatchedContract> {
    return this.exclusive(address.trim(), async () => {
      const contract = this.requireFundable(address);
      const session = this.openSession(contract);
      if (session.status !== 'collecting_inputs') {
        throw new Error(`Funding session is ${session.status}; inputs are closed.`);
      }
      if (this.now() > session.inputsDeadlineMs) throw new Error('The inputs deadline has passed.');
      if (req.side !== 'short' && req.side !== 'long') throw new Error('side must be short or long.');
      if (session[req.side]) throw new Error(`The ${req.side} side already submitted inputs.`);

      const outpoints = Array.isArray(req.outpoints) ? req.outpoints.map(String) : [];
      if (outpoints.length === 0 || outpoints.length > 20) {
        throw new Error('outpoints must list 1-20 "txid:vout" entries.');
      }
      for (const outpoint of outpoints) {
        if (!OUTPOINT_PATTERN.test(outpoint)) throw new Error(`Bad outpoint "${outpoint}".`);
      }
      const changeAddress = String(req.changeAddress ?? '');
      const decoded = cashAddressToLockingBytecode(changeAddress);
      if (typeof decoded === 'string' || decoded.prefix !== this.addressPrefix) {
        throw new Error(`changeAddress must be a ${this.addressPrefix}: CashAddress.`);
      }
      const digest = fundingInputsSigningDigest({
        contractAddress: contract.contractAddress,
        side: req.side,
        outpoints,
        changeAddress,
      });
      const auth = await authorize({
        digest,
        publicKeyHex: sideMutualRedeemKey(contract, req.side),
        signature: String(req.signature),
        chain: this.chain,
        addressPrefix: this.addressPrefix,
      });
      if (!auth.ok) {
        throw new Error(`Signature does not verify for the ${req.side} side's key: ${auth.reason}.`);
      }
      if (auth.kind === 'proof' && [...auth.outpoints].sort().join(',') !== [...outpoints].sort().join(',')) {
        throw new Error('The proof transaction must spend exactly the submitted outpoints.');
      }

      const inputs = await resolveFundingInputs(
        this.chain,
        outpoints.map((o) => {
          const [txid, vout] = o.split(':');
          return { txid, vout: Number(vout) };
        }),
        this.addressPrefix,
      );
      const next: FundingSessionState = {
        ...session,
        [req.side]: {
          changeAddress,
          submittedAtMs: this.now(),
          inputs: inputs.map((input) => ({
            txid: input.txid,
            vout: input.vout,
            satoshis: input.satoshis.toString(),
            lockingBytecodeHex: input.lockingBytecodeHex,
          })),
        },
      };

      if (next.short && next.long) {
        // Throws (and nothing is saved) if the coins don't cover the side's due.
        const plan = this.plan(contract, next);
        next.status = 'collecting_signatures';
        next.unsignedTransactionHex = plan.unsignedTransactionHex;
        next.walletConnectRequests = {
          short: toWalletConnectJson(plan.short.walletConnectRequest),
          long: toWalletConnectJson(plan.long.walletConnectRequest),
        };
        next.signingDeadlineMs = this.now() + this.signingWindowMs;
      }
      return this.save({ ...contract, fundingSession: next });
    });
  }

  /** A side returns its wallet-signed copy; the second one completes and broadcasts. */
  async submitSignature(
    address: string,
    req: SubmitFundingSignatureRequest,
  ): Promise<MatchedContract> {
    return this.exclusive(address.trim(), async () => {
      const contract = this.requireFundable(address);
      const session = contract.fundingSession;
      if (!session || session.status !== 'collecting_signatures') {
        throw new Error('Funding session is not collecting signatures.');
      }
      if (this.now() > (session.signingDeadlineMs ?? 0)) {
        throw new Error('The signing deadline has passed.');
      }
      if (req.side !== 'short' && req.side !== 'long') throw new Error('side must be short or long.');
      const hex = String(req.signedTransactionHex ?? '').trim().toLowerCase();
      if (!/^[0-9a-f]+$/.test(hex) || typeof decodeTransaction(hexToBin(hex)) === 'string') {
        throw new Error('signedTransactionHex is not a transaction.');
      }
      const sideState = session[req.side];
      if (!sideState) throw new Error(`The ${req.side} side has no inputs.`);
      const next: FundingSessionState = {
        ...session,
        [req.side]: { ...sideState, signedTransactionHex: hex },
      };
      if (!next.short?.signedTransactionHex || !next.long?.signedTransactionHex) {
        return this.save({ ...contract, fundingSession: next });
      }

      // Throws without saving when this side's signatures don't check out.
      const merged = mergeSignedFunding(
        this.plan(contract, next),
        next.short.signedTransactionHex,
        next.long.signedTransactionHex,
      );

      const moved = this.priceMoveBps(contract);
      if (moved !== null && moved > this.maxPriceMoveBps) {
        return this.voidContract(
          { ...contract, fundingSession: next },
          [],
          `Oracle price moved ${moved} bps since the start price; funding was not broadcast.`,
        );
      }

      const txid = await this.chain.sendRawTransaction(merged.transactionHex);
      this.store.recordFundingOutcome(contract.shortMutualRedeemPublicKey, 'completed');
      this.store.recordFundingOutcome(contract.longMutualRedeemPublicKey, 'completed');
      const saved = await this.save({
        ...contract,
        fundingSession: { ...next, status: 'broadcast', fundingTxId: txid.toLowerCase() },
      });
      try {
        return await this.settlementWatcher.verifyFunding(saved.contractAddress, txid);
      } catch {
        // The watcher picks the funding up on its next poll.
        return saved;
      }
    });
  }

  private priceMoveBps(contract: MatchedContract): number | null {
    const tick = this.oracleService.getCachedTick(contract.oraclePublicKey);
    if (!tick) return null;
    const start = BigInt(contract.startPrice);
    const diff = BigInt(tick.priceValue) - start;
    return Number(((diff < 0n ? -diff : diff) * 10_000n) / start);
  }

  private async voidContract(
    contract: MatchedContract,
    defaultedSides: ContractSide[],
    error: string,
  ): Promise<MatchedContract> {
    for (const side of defaultedSides) {
      this.store.recordFundingOutcome(sideMutualRedeemKey(contract, side), 'default');
    }
    const voided = await this.save({
      ...contract,
      status: 'voided',
      fundingSession: {
        ...this.openSession(contract),
        status: 'failed',
        error,
        defaultedSide: defaultedSides.length === 1 ? defaultedSides[0] : undefined,
      },
    });
    await this.onVoided?.(voided, defaultedSides);
    return voided;
  }

  /** Voids contracts whose funding deadlines passed; the missing side(s) defaulted. */
  async expireSessions(): Promise<number> {
    let expired = 0;
    const now = this.now();
    for (const contract of this.store.getContracts()) {
      if (contract.status !== 'awaiting_funding' || this.busy.has(contract.contractAddress)) continue;
      const session = this.openSession(contract);
      let missing: ContractSide[] = [];
      if (session.status === 'collecting_inputs' && now > session.inputsDeadlineMs) {
        missing = (['short', 'long'] as const).filter((side) => !session[side]);
      } else if (
        session.status === 'collecting_signatures' &&
        now > (session.signingDeadlineMs ?? 0)
      ) {
        missing = (['short', 'long'] as const).filter((side) => !session[side]?.signedTransactionHex);
      } else {
        continue;
      }
      // Never void a contract that was funded some other way.
      try {
        const checked = await this.settlementWatcher.verifyFunding(contract.contractAddress);
        if (checked.status !== 'awaiting_funding') continue;
      } catch {
        continue;
      }
      await this.voidContract(
        contract,
        missing,
        `Funding deadline passed without ${missing.join(' and ')} side.`,
      );
      expired += 1;
    }
    return expired;
  }
}
