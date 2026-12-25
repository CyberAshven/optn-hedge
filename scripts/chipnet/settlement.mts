// Checks on the chain how a hedge contract (contract 1) was paid out. The terms come from the site, all else from an
// Electrum server: the transaction and its block, the signed prices in it, and what each side should have got.
//   settlement.mts <address of the contract>
import {
  type AuthenticationInstructionPush,
  type Transaction,
  binToHex,
  decodeAuthenticationInstructions,
  decodeTransaction,
  hash256,
  hexToBin,
  lockingBytecodeToCashAddress,
  secp256k1,
  sha256,
} from '@bitauth/libauth';
import type { MatchedContract } from '../../apps/web/src/types';
import { SITE, localTime, ok } from './lib/common.mts';
import { electrum } from './lib/electrum.mts';

/** The least the contract pays a side. */
const DUST = 1332n;

const address = process.argv[2];
if (!address) throw new Error('Name the address of a contract.');
const answer = await fetch(`${SITE}/api/v1/contracts/${address}`);
if (!answer.ok) throw new Error(await answer.text());
const { contract } = (await answer.json()) as { contract: MatchedContract };
const { ask, close } = electrum();

const say = (text: string): void => console.log(`       ${text}`);
function check(what: string, isRight: boolean): void {
  console.log(isRight ? 'ok    ' : 'WRONG ', what);
  if (!isRight) process.exitCode = 1;
}
const time = (seconds: number): string => localTime(seconds * 1000);
const dollars = (units: number): string =>
  `${((units * contract.humanStartPrice) / Number(contract.startPrice)).toFixed(2)} ${contract.unitCode}`;
/** The other way around, as blocks and transactions are named. */
const nameOf = (hash: Uint8Array): string => binToHex(Uint8Array.from(hash).reverse());
const addressOf = (lockingBytecode: Uint8Array): string =>
  ok(lockingBytecodeToCashAddress({ bytecode: lockingBytecode, prefix: 'bchtest' })).address;
const number = (bytes: Uint8Array, at: number): number =>
  new DataView(bytes.buffer, bytes.byteOffset).getUint32(at, true);

async function read(txid: string): Promise<Transaction> {
  const raw = hexToBin(await ask<string>('blockchain.transaction.get', txid));
  if (nameOf(hash256(raw)) !== txid) throw new Error(`The server sent another transaction than ${txid}.`);
  return ok(decodeTransaction(raw));
}

async function checkBlock(txid: string, height: number): Promise<void> {
  const { merkle, pos } = await ask<{ merkle: string[]; pos: number }>(
    'blockchain.transaction.get_merkle',
    txid,
    height,
  );
  const header = hexToBin(await ask<string>('blockchain.block.header', height));
  const tip = await ask<{ height: number }>('blockchain.headers.get_tip');
  let node: Uint8Array = hexToBin(txid).reverse();
  merkle.forEach((name, level) => {
    const other = hexToBin(name).reverse();
    node = hash256(Uint8Array.from((pos >> level) & 1 ? [...other, ...node] : [...node, ...other]));
  });
  const [block, mined] = [nameOf(hash256(header)), time(number(header, 68))];
  say(`Block ${height}, ${block}, mined ${mined}, ${tip.height - height + 1} confirmations`);
  check('The transaction is in that block', binToHex(node) === binToHex(header.slice(36, 68)));
}

/** The prices in the script that spent the contract, the older one first. */
function pricesIn(unlockingBytecode: Uint8Array) {
  const oracle = hexToBin(contract.oraclePublicKey);
  const pushes = (decodeAuthenticationInstructions(unlockingBytecode) as AuthenticationInstructionPush[]).map(
    ({ data }) => data,
  );
  return pushes
    .filter((message) => message?.length === 16)
    .map((message) => ({
      signedAt: number(message, 0),
      sequence: number(message, 8),
      value: number(message, 12),
      isSigned: pushes.some(
        (push) => push?.length === 64 && secp256k1.verifySignatureSchnorr(push, oracle, sha256.hash(message)),
      ),
    }))
    .sort((a, b) => a.sequence - b.sequence);
}

function checkPayout({ inputs, outputs }: Transaction): void {
  const [before, last] = pricesIn(inputs[0].unlockingBytecode);
  if (!last) {
    say('Both sides ended it together, without a price of the oracle');
    outputs.forEach((output) => say(`${output.valueSatoshis} sats to ${addressOf(output.lockingBytecode)}`));
    return;
  }
  const [low, high] = [Number(contract.lowLiquidationPrice), Number(contract.highLiquidationPrice)];
  const end = Number(contract.maturityTimestamp);
  const isLiquidation = last.value <= low || last.value >= high;
  say(`Price ${dollars(last.value)}, signed ${time(last.signedAt)}. The one before it: ${time(before.signedAt)}`);
  check('The oracle of the contract signed both', before.isSigned && last.isSigned);
  check('No price is missing between them', before.sequence + 1 === last.sequence);
  check(
    isLiquidation ? 'The price is at a limit of the contract' : `It is the first one after the end, ${time(end)}`,
    isLiquidation || (before.signedAt < end && last.signedAt >= end),
  );

  const price = BigInt(Math.min(high, Math.max(low, last.value)));
  const owed = BigInt(contract.nominalUnitsXSatsPerBch) / price - BigInt(contract.satsForNominalUnitsAtHighLiquidation);
  const short = owed > DUST ? owed : DUST;
  const rest = BigInt(contract.payoutSats) - short;
  const sides = [
    { name: 'The short side', to: contract.shortPayoutAddress, due: short },
    { name: 'The long side', to: contract.longPayoutAddress, due: rest > DUST ? rest : DUST },
  ];
  for (const { name, to, due } of sides) {
    const worth = dollars((Number(due) * last.value) / 1e8);
    check(
      `${name} got the ${due} sats it is due (${worth}), on ${to}`,
      outputs.some((output) => addressOf(output.lockingBytecode) === to && output.valueSatoshis === due),
    );
  }
}

say(`${address}, ${dollars(contract.nominalUnits)}, ${contract.status}`);
const history = await ask<Array<{ tx_hash: string; height: number }>>('blockchain.address.get_history', address);
const transactions = await Promise.all(history.map(({ tx_hash }) => read(tx_hash)));
// The same two people may have used one address for several contracts with the same terms.
const coins = transactions.flatMap(({ outputs }, index) =>
  outputs.flatMap(({ lockingBytecode, valueSatoshis }, output) =>
    addressOf(lockingBytecode) === address ? [{ txid: history[index].tx_hash, output, valueSatoshis }] : [],
  ),
);
for (const { txid, output, valueSatoshis } of coins) {
  say('');
  say(`${valueSatoshis} sats in ${txid}:${output}`);
  const spentIn = transactions.findIndex(({ inputs }) =>
    inputs.some((input) => binToHex(input.outpointTransactionHash) === txid && input.outpointIndex === output),
  );
  if (spentIn === -1) {
    say('Still locked');
    continue;
  }
  const { tx_hash, height } = history[spentIn];
  say(`Paid out in ${tx_hash}`);
  if (height > 0) await checkBlock(tx_hash, height);
  else say('Not in a block yet');
  checkPayout(transactions[spentIn]);
}
close();
