import { binToHex, decodeTransaction, hexToBin } from '@bitauth/libauth';
import type { ContractSettlement, MatchedContract } from '@optn-hedge/shared';
import type { ChainClient } from './chainClient.js';

/**
 * A contract address follows from the two keys, the size and the signed start price. The same two parties who
 * fill the same size twice at one price therefore get one address with two coins. A contract record follows one
 * coin at a time and moves to the next when that one settles.
 */

export interface ContractCoin {
  txid: string;
  vout: number;
}

export function spendsCoin(transactionHex: string, coin: ContractCoin): boolean {
  const transaction = decodeTransaction(hexToBin(transactionHex));
  if (typeof transaction === 'string') throw new Error(`Transaction does not decode: ${transaction}`);
  return transaction.inputs.some(
    (input) => binToHex(input.outpointTransactionHash) === coin.txid && input.outpointIndex === coin.vout,
  );
}

/** Another unspent coin that holds this contract, if there is one. */
export async function findOtherCoin(chain: ChainClient, contract: MatchedContract): Promise<ContractCoin | null> {
  const known = new Set([
    contract.fundingTxId,
    ...(contract.earlierSettlements ?? []).map((settlement) => settlement.fundingTxId),
  ]);
  const coin = (await chain.getUtxos(contract.contractAddress)).find(
    (utxo) =>
      !known.has(utxo.txid.toLowerCase()) && !utxo.hasToken && utxo.satoshis.toString() === contract.fundingSatoshis,
  );
  return coin ? { txid: coin.txid.toLowerCase(), vout: coin.vout } : null;
}

/** The record moved to another coin that holds the same contract. */
export function moveToCoin(contract: MatchedContract, coin: ContractCoin): MatchedContract {
  const earlierSettlements = [...(contract.earlierSettlements ?? [])];
  if (contract.fundingTxId && contract.settlementTxId && contract.settlementType) {
    earlierSettlements.push({
      fundingTxId: contract.fundingTxId,
      settlementTxId: contract.settlementTxId,
      settlementType: contract.settlementType,
      settledAtMs: contract.settledAtMs ?? 0,
    });
  }
  return {
    ...contract,
    status: 'funded',
    fundingTxId: coin.txid,
    fundingOutputIndex: coin.vout,
    fundingHeight: 0,
    earlierSettlements,
    mutualClose: undefined,
    settlementEvaluation: undefined,
    settlementTxId: undefined,
    settlementType: undefined,
    settlementError: undefined,
    settledAtMs: undefined,
  };
}

/** The record after its coin was paid out; it moves on when another coin holds the contract. */
export function settleCoin(
  contract: MatchedContract,
  settlement: Omit<ContractSettlement, 'fundingTxId'>,
  next: ContractCoin | null,
): MatchedContract {
  const settled: MatchedContract = {
    ...contract,
    ...settlement,
    status: 'settled',
    settlementError: undefined,
  };
  return next ? moveToCoin(settled, next) : settled;
}
