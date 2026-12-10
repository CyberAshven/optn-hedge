import {
  SigningSerializationFlag,
  binToHex,
  createVirtualMachineBCH2023,
  decodePrivateKeyWif,
  decodeTransaction,
  encodeDataPush,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash256,
  hashTransaction,
  hexToBin,
  secp256k1,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import type { MatchedContract } from '@optn-hedge/shared';
import { beforeAll, describe, expect, it } from 'vitest';
import {
  P2PKH_INPUT_BYTES,
  mergeSignedFunding,
  planFunding,
  resolveFundingInputs,
  toWalletConnectJson,
  type FundingInput,
  type FundingPlan,
} from '../services/fundingCoordinator.js';
import {
  addressToLockingBytecodeHex,
  expectedContractOutputSatoshis,
  verifyFundingTransaction,
} from '../services/fundingVerifier.js';
import { FakeChain, createContractFixture, makeTestIdentity } from './fixtures.js';

const SHORT = makeTestIdentity(11);
const LONG = makeTestIdentity(22);
const SHORT_BYTECODE = addressToLockingBytecodeHex(SHORT.address);
const LONG_BYTECODE = addressToLockingBytecodeHex(LONG.address);
const P2PKH_OUTPUT_BYTES = 34n;
const SIGHASH_ALL_FORKID = SigningSerializationFlag.allOutputs | SigningSerializationFlag.forkId;

function decode(hex: string): TransactionCommon {
  const tx = decodeTransaction(hexToBin(hex));
  if (typeof tx === 'string') throw new Error(tx);
  return tx;
}

/** Test-only P2PKH signer: Schnorr, SIGHASH_ALL|FORKID, only the given input indexes. */
function signP2pkhInputs(
  transaction: TransactionCommon,
  sourceOutputs: Output[],
  wif: string,
  indexes: number[],
): string {
  const key = decodePrivateKeyWif(wif);
  if (typeof key === 'string') throw new Error(key);
  const publicKey = secp256k1.derivePublicKeyCompressed(key.privateKey);
  if (typeof publicKey === 'string') throw new Error(publicKey);
  const inputs = transaction.inputs.map((input, index) => {
    if (!indexes.includes(index)) return input;
    const serialization = generateSigningSerializationBCH(
      { inputIndex: index, sourceOutputs, transaction },
      {
        coveredBytecode: sourceOutputs[index].lockingBytecode,
        signingSerializationType: Uint8Array.of(SIGHASH_ALL_FORKID),
      },
    );
    const signature = secp256k1.signMessageHashSchnorr(key.privateKey, hash256(serialization));
    if (typeof signature === 'string') throw new Error(signature);
    return {
      ...input,
      unlockingBytecode: flattenBinArray([
        encodeDataPush(flattenBinArray([signature, Uint8Array.of(SIGHASH_ALL_FORKID)])),
        encodeDataPush(publicKey),
      ]),
    };
  });
  return binToHex(encodeTransaction({ ...transaction, inputs }));
}

function signSide(plan: FundingPlan, side: 'short' | 'long', indexes?: number[]): string {
  const request = plan[side].walletConnectRequest;
  return signP2pkhInputs(
    decode(request.transaction),
    request.sourceOutputs,
    side === 'short' ? SHORT.wif : LONG.wif,
    indexes ?? plan[side].inputIndexes,
  );
}

function input(txidByte: string, vout: number, satoshis: bigint, lockingBytecodeHex: string): FundingInput {
  return { txid: txidByte.repeat(32), vout, satoshis, lockingBytecodeHex };
}

// an extended json parser compatible with `stringify` from libauth (wc2-bch-bcr)
const parseExtendedJson = (jsonString: string) => {
  const uint8ArrayRegex = /^<Uint8Array: 0x(?<hex>[0-9a-f]*)>$/u;
  const bigIntRegex = /^<bigint: (?<bigint>[0-9]*)n>$/;

  return JSON.parse(jsonString, (_key, value) => {
    if (typeof value === 'string') {
      const bigintMatch = value.match(bigIntRegex);
      if (bigintMatch) {
        return BigInt(bigintMatch[1]);
      }
      const uint8ArrayMatch = value.match(uint8ArrayRegex);
      if (uint8ArrayMatch) {
        return hexToBin(uint8ArrayMatch[1]);
      }
    }
    return value;
  });
};

let contract: MatchedContract;
let shortDue0: bigint;
let longDue0: bigint;
/** Overhead + contract output + fee outputs, computed independently of the module. */
let sharedBytes: bigint;

/** Fee a side pays with `inputCount` inputs and no change output, at 1 sat/byte. */
function feeWithoutChange(side: 'short' | 'long', inputCount: number): bigint {
  const share = side === 'short' ? sharedBytes - sharedBytes / 2n : sharedBytes / 2n;
  return BigInt(inputCount) * P2PKH_INPUT_BYTES + share;
}

beforeAll(async () => {
  ({ contract } = await createContractFixture());
  const feeTotal = contract.devFeeOutputs.reduce((sum, fee) => sum + BigInt(fee.satoshis), 0n);
  shortDue0 = BigInt(contract.shortInputSatoshis) + feeTotal;
  longDue0 =
    BigInt(contract.longInputSatoshis) + BigInt(contract.minerCostInSatoshis) + 1332n;
  // version+locktime 8, 1-byte input/output counts, P2SH32 contract output 44, P2PKH fee outputs 34.
  sharedBytes = 8n + 1n + 1n + 44n + 34n * BigInt(contract.devFeeOutputs.length);
}, 20_000);

describe('planFunding + mergeSignedFunding', () => {
  it('funds the contract from two short inputs and one long input with change on both sides', () => {
    expect(contract.devFeeOutputs.length).toBeGreaterThan(0);
    const shortInputs = [
      input('b2', 1, shortDue0 / 2n + 10_000n, SHORT_BYTECODE),
      input('a1', 3, shortDue0 / 2n + 20_000n, SHORT_BYTECODE),
    ];
    const longInputs = [input('c3', 0, longDue0 + 50_000n, LONG_BYTECODE)];
    const plan = planFunding({
      contract,
      premiumSatoshis: 0n,
      short: { inputs: shortInputs, changeAddress: SHORT.address },
      long: { inputs: longInputs, changeAddress: LONG.address },
    });

    // Short inputs first, sorted by txid.
    expect(plan.transaction.inputs.map((i) => binToHex(i.outpointTransactionHash))).toEqual([
      'a1'.repeat(32),
      'b2'.repeat(32),
      'c3'.repeat(32),
    ]);
    expect(plan.short.inputIndexes).toEqual([0, 1]);
    expect(plan.long.inputIndexes).toEqual([2]);
    expect(plan.transaction.inputs.every((i) => i.sequenceNumber === 0xffffffff)).toBe(true);
    expect(plan.transaction.version).toBe(2);
    expect(plan.transaction.locktime).toBe(0);

    expect(plan.short.minerFeeSatoshis).toBe(feeWithoutChange('short', 2) + P2PKH_OUTPUT_BYTES);
    expect(plan.long.minerFeeSatoshis).toBe(feeWithoutChange('long', 1) + P2PKH_OUTPUT_BYTES);
    expect(plan.short.changeSatoshis).toBe(
      plan.short.inputSatoshis - shortDue0 - plan.short.minerFeeSatoshis,
    );
    expect(plan.long.changeSatoshis).toBe(
      plan.long.inputSatoshis - longDue0 - plan.long.minerFeeSatoshis,
    );

    const outputs = plan.transaction.outputs;
    expect(outputs).toHaveLength(1 + contract.devFeeOutputs.length + 2);
    expect(outputs[0].valueSatoshis).toBe(expectedContractOutputSatoshis(contract));
    contract.devFeeOutputs.forEach((fee, index) => {
      expect(binToHex(outputs[index + 1].lockingBytecode)).toBe(
        addressToLockingBytecodeHex(fee.address),
      );
      expect(outputs[index + 1].valueSatoshis).toBe(BigInt(fee.satoshis));
    });
    expect(plan.short.changeOutputIndex).toBe(contract.devFeeOutputs.length + 1);
    expect(plan.long.changeOutputIndex).toBe(contract.devFeeOutputs.length + 2);
    expect(binToHex(outputs[plan.short.changeOutputIndex!].lockingBytecode)).toBe(SHORT_BYTECODE);
    expect(binToHex(outputs[plan.long.changeOutputIndex!].lockingBytecode)).toBe(LONG_BYTECODE);

    // The long wallet scribbles on a short input: the merge must ignore it.
    const longTx = decode(signSide(plan, 'long'));
    longTx.inputs[0] = { ...longTx.inputs[0], unlockingBytecode: Uint8Array.of(0x51) };
    const merged = mergeSignedFunding(plan, signSide(plan, 'short'), binToHex(encodeTransaction(longTx)));

    const final = decode(merged.transactionHex);
    expect(merged.txid).toBe(hashTransaction(hexToBin(merged.transactionHex)));
    expect(
      createVirtualMachineBCH2023().verify({ transaction: final, sourceOutputs: plan.sourceOutputs }),
    ).toBe(true);
    expect(verifyFundingTransaction(merged.transactionHex, contract)).toEqual({
      ok: true,
      fundingOutputIndex: 0,
      fundingSatoshis: expectedContractOutputSatoshis(contract),
    });
    const inputTotal = plan.short.inputSatoshis + plan.long.inputSatoshis;
    const outputTotal = final.outputs.reduce((sum, o) => sum + o.valueSatoshis, 0n);
    const size = BigInt(hexToBin(merged.transactionHex).length);
    expect(inputTotal - outputTotal).toBe(plan.short.minerFeeSatoshis + plan.long.minerFeeSatoshis);
    expect(inputTotal - outputTotal).toBeGreaterThanOrEqual(size);
    // 65-byte Schnorr inputs are 141 bytes, 7 under the 148-byte budget.
    expect(inputTotal - outputTotal - size).toBe(3n * (P2PKH_INPUT_BYTES - 141n));
  });

  it('accepts inputs that exactly cover due + fee with no change; 1 sat less is insufficient', () => {
    const exactShort = shortDue0 + feeWithoutChange('short', 1);
    const exactLong = longDue0 + feeWithoutChange('long', 1);
    const plan = planFunding({
      contract,
      premiumSatoshis: 0n,
      short: { inputs: [input('d4', 0, exactShort, SHORT_BYTECODE)], changeAddress: SHORT.address },
      long: { inputs: [input('e5', 0, exactLong, LONG_BYTECODE)], changeAddress: LONG.address },
    });
    expect(plan.short.changeSatoshis).toBe(0n);
    expect(plan.long.changeSatoshis).toBe(0n);
    expect(plan.short.changeOutputIndex).toBeNull();
    expect(plan.long.changeOutputIndex).toBeNull();
    expect(plan.transaction.outputs).toHaveLength(1 + contract.devFeeOutputs.length);
    const merged = mergeSignedFunding(plan, signSide(plan, 'short'), signSide(plan, 'long'));
    expect(verifyFundingTransaction(merged.transactionHex, contract).ok).toBe(true);

    expect(() =>
      planFunding({
        contract,
        premiumSatoshis: 0n,
        short: {
          inputs: [input('d4', 0, exactShort - 1n, SHORT_BYTECODE)],
          changeAddress: SHORT.address,
        },
        long: { inputs: [input('e5', 0, exactLong, LONG_BYTECODE)], changeAddress: LONG.address },
      }),
    ).toThrow(/Insufficient funds on the short side.*short by 1 sats/);
    expect(() =>
      planFunding({
        contract,
        premiumSatoshis: 0n,
        short: { inputs: [input('d4', 0, exactShort, SHORT_BYTECODE)], changeAddress: SHORT.address },
        long: {
          inputs: [input('e5', 0, exactLong - 1n, LONG_BYTECODE)],
          changeAddress: LONG.address,
        },
      }),
    ).toThrow(/Insufficient funds on the long side.*short by 1 sats/);
  });

  it('creates a change output at exactly 546 sats; 545 goes to the miner instead', () => {
    const withChangeFee = feeWithoutChange('short', 1) + P2PKH_OUTPUT_BYTES;
    const longInputs = [input('e5', 0, longDue0 + feeWithoutChange('long', 1), LONG_BYTECODE)];
    const planWith = (extra: bigint) =>
      planFunding({
        contract,
        premiumSatoshis: 0n,
        short: {
          inputs: [input('d4', 0, shortDue0 + withChangeFee + extra, SHORT_BYTECODE)],
          changeAddress: SHORT.address,
        },
        long: { inputs: longInputs, changeAddress: LONG.address },
      });

    const at546 = planWith(546n);
    expect(at546.short.changeSatoshis).toBe(546n);
    expect(at546.short.minerFeeSatoshis).toBe(withChangeFee);
    expect(at546.transaction.outputs[at546.short.changeOutputIndex!].valueSatoshis).toBe(546n);
    mergeSignedFunding(at546, signSide(at546, 'short'), signSide(at546, 'long'));

    const at545 = planWith(545n);
    expect(at545.short.changeSatoshis).toBe(0n);
    expect(at545.short.changeOutputIndex).toBeNull();
    expect(at545.short.minerFeeSatoshis).toBe(withChangeFee + 545n);
    expect(at545.transaction.outputs).toHaveLength(1 + contract.devFeeOutputs.length);
    mergeSignedFunding(at545, signSide(at545, 'short'), signSide(at545, 'long'));
  });

  it('shifts dues by exactly the premium in both directions', () => {
    const plenty = 10n ** 9n;
    const planFor = (premiumSatoshis: bigint) =>
      planFunding({
        contract,
        premiumSatoshis,
        short: { inputs: [input('d4', 0, plenty, SHORT_BYTECODE)], changeAddress: SHORT.address },
        long: { inputs: [input('e5', 0, plenty, LONG_BYTECODE)], changeAddress: LONG.address },
      });
    const base = planFor(0n);
    expect(base.short.dueSatoshis).toBe(shortDue0);
    expect(base.long.dueSatoshis).toBe(longDue0);
    for (const premium of [12_345n, -12_345n]) {
      const shifted = planFor(premium);
      expect(shifted.short.dueSatoshis).toBe(shortDue0 + premium);
      expect(shifted.long.dueSatoshis).toBe(longDue0 - premium);
      expect(shifted.short.changeSatoshis).toBe(base.short.changeSatoshis - premium);
      expect(shifted.long.changeSatoshis).toBe(base.long.changeSatoshis + premium);
      expect(shifted.transaction.outputs[0].valueSatoshis).toBe(
        expectedContractOutputSatoshis(contract),
      );
    }

    expect(planFor(longDue0 - 1n).long.dueSatoshis).toBe(1n);
    expect(() => planFor(longDue0)).toThrow(/nothing to fund.*long due 0/);
    expect(planFor(-(shortDue0 - 1n)).short.dueSatoshis).toBe(1n);
    expect(() => planFor(-shortDue0)).toThrow(/nothing to fund.*short due 0/);
  });

  it('rejects the same outpoint used by both sides and non-P2PKH inputs', () => {
    expect(() =>
      planFunding({
        contract,
        premiumSatoshis: 0n,
        short: { inputs: [input('d4', 0, 10n ** 9n, SHORT_BYTECODE)], changeAddress: SHORT.address },
        long: { inputs: [input('d4', 0, 10n ** 9n, LONG_BYTECODE)], changeAddress: LONG.address },
      }),
    ).toThrow(/used more than once/);
    expect(() =>
      planFunding({
        contract,
        premiumSatoshis: 0n,
        short: {
          inputs: [
            input('d4', 0, 10n ** 9n, addressToLockingBytecodeHex(contract.contractAddress)),
          ],
          changeAddress: SHORT.address,
        },
        long: { inputs: [input('e5', 0, 10n ** 9n, LONG_BYTECODE)], changeAddress: LONG.address },
      }),
    ).toThrow(/not a P2PKH output/);
  });
});

describe('mergeSignedFunding rejections', () => {
  let plan: FundingPlan;

  beforeAll(() => {
    plan = planFunding({
      contract,
      premiumSatoshis: 5_000n,
      short: {
        inputs: [
          input('a1', 0, shortDue0 / 2n + 100_000n, SHORT_BYTECODE),
          input('a2', 1, shortDue0 / 2n + 100_000n, SHORT_BYTECODE),
        ],
        changeAddress: SHORT.address,
      },
      long: {
        inputs: [input('b1', 0, longDue0 + 100_000n, LONG_BYTECODE)],
        changeAddress: LONG.address,
      },
    });
  });

  it('rejects a signed copy with a changed output value', () => {
    const tampered = decode(plan.unsignedTransactionHex);
    tampered.outputs[0] = {
      ...tampered.outputs[0],
      valueSatoshis: tampered.outputs[0].valueSatoshis - 1n,
    };
    const signedLong = signP2pkhInputs(tampered, plan.sourceOutputs, LONG.wif, plan.long.inputIndexes);
    expect(() => mergeSignedFunding(plan, signSide(plan, 'short'), signedLong)).toThrow(
      /long-signed funding transaction changed output 0/,
    );
  });

  it('rejects a signed copy with the inputs reordered', () => {
    const signed = decode(signSide(plan, 'short'));
    const reordered = { ...signed, inputs: [signed.inputs[1], signed.inputs[0], signed.inputs[2]] };
    expect(() =>
      mergeSignedFunding(plan, binToHex(encodeTransaction(reordered)), signSide(plan, 'long')),
    ).toThrow(/short-signed funding transaction changed input 0/);
  });

  it('rejects a side that left one of its inputs unsigned', () => {
    expect(() =>
      mergeSignedFunding(plan, signSide(plan, 'short', [0]), signSide(plan, 'long')),
    ).toThrow(/short side left funding input 1 unsigned/);
  });

  it('rejects a merged transaction paying less than size × plan fee rate', () => {
    const shortHex = signSide(plan, 'short');
    const longHex = signSide(plan, 'long');
    expect(() => mergeSignedFunding(plan, shortHex, longHex)).not.toThrow();
    // The plan budgeted 1 sat/byte; holding the merge to 2 sat/byte must fail.
    expect(() =>
      mergeSignedFunding({ ...plan, feeRateSatsPerByte: 2n }, shortHex, longHex),
    ).toThrow(/sats in fees; \d+ bytes at 2 sat\/byte need at least/);
  });

  it('rejects a signature made over a different transaction', () => {
    const other = decode(plan.unsignedTransactionHex);
    const last = other.outputs.length - 1;
    other.outputs[last] = {
      ...other.outputs[last],
      valueSatoshis: other.outputs[last].valueSatoshis - 1n,
    };
    const signedOther = decode(
      signP2pkhInputs(other, plan.sourceOutputs, LONG.wif, plan.long.inputIndexes),
    );
    // Transplant the long signature into an otherwise byte-identical copy of the plan.
    const transplanted = decode(plan.unsignedTransactionHex);
    const index = plan.long.inputIndexes[0];
    transplanted.inputs[index] = {
      ...transplanted.inputs[index],
      unlockingBytecode: signedOther.inputs[index].unlockingBytecode,
    };
    expect(() =>
      mergeSignedFunding(plan, signSide(plan, 'short'), binToHex(encodeTransaction(transplanted))),
    ).toThrow(/fails verification/);
  });
});

describe('WalletConnect request', () => {
  it('round-trips through the wc2-bch-bcr extended JSON parser with every input unsigned', () => {
    const plan = planFunding({
      contract,
      premiumSatoshis: -7_000n,
      short: { inputs: [input('d4', 2, 10n ** 9n, SHORT_BYTECODE)], changeAddress: SHORT.address },
      long: {
        inputs: [input('e5', 0, 10n ** 9n, LONG_BYTECODE), input('e6', 7, 1_000n, LONG_BYTECODE)],
        changeAddress: LONG.address,
      },
    });
    for (const side of ['short', 'long'] as const) {
      const request = plan[side].walletConnectRequest;
      const parsed = parseExtendedJson(toWalletConnectJson(request));
      expect(parsed).toEqual(request);
      expect(parsed.broadcast).toBe(false);
      expect(parsed.userPrompt).toMatch(/^Fund OPTN Hedge contract /);
      expect(parsed.transaction).toBe(plan.unsignedTransactionHex);
      expect(parsed.sourceOutputs).toHaveLength(3);
      parsed.sourceOutputs.forEach((source: Output & { unlockingBytecode: Uint8Array }, index: number) => {
        expect(source.unlockingBytecode).toEqual(new Uint8Array());
        expect(source.valueSatoshis).toBe(plan.sourceOutputs[index].valueSatoshis);
        expect(binToHex(source.lockingBytecode)).toBe(index === 0 ? SHORT_BYTECODE : LONG_BYTECODE);
      });
      expect(decode(parsed.transaction).inputs.every((i) => i.unlockingBytecode.length === 0)).toBe(
        true,
      );
    }
  });
});

describe('resolveFundingInputs', () => {
  function fundingSourceTx(outputs: Output[]): { txid: string; hex: string } {
    const bin = encodeTransaction({
      version: 2,
      locktime: 0,
      inputs: [
        {
          outpointTransactionHash: new Uint8Array(32).fill(0x99),
          outpointIndex: 0,
          sequenceNumber: 0xffffffff,
          unlockingBytecode: Uint8Array.of(0x51),
        },
      ],
      outputs,
    });
    return { txid: hashTransaction(bin), hex: binToHex(bin) };
  }

  let chain: FakeChain;
  let source: { txid: string; hex: string };

  beforeAll(() => {
    chain = new FakeChain();
    source = fundingSourceTx([
      { lockingBytecode: hexToBin(SHORT_BYTECODE), valueSatoshis: 50_000n },
      {
        lockingBytecode: hexToBin(SHORT_BYTECODE),
        valueSatoshis: 1_000n,
        token: { amount: 100n, category: new Uint8Array(32).fill(0xab) },
      },
      {
        lockingBytecode: hexToBin(addressToLockingBytecodeHex(contract.contractAddress)),
        valueSatoshis: 60_000n,
      },
      { lockingBytecode: hexToBin(SHORT_BYTECODE), valueSatoshis: 70_000n },
    ]);
    chain.transactions.set(source.txid, source.hex);
    chain.utxos.set(SHORT.address, [
      { txid: source.txid, vout: 0, satoshis: 50_000n, height: 1 },
      { txid: source.txid, vout: 1, satoshis: 1_000n, height: 1 },
    ]);
    chain.utxos.set(contract.contractAddress, [
      { txid: source.txid, vout: 2, satoshis: 60_000n, height: 1 },
    ]);
  });

  it('resolves an unspent P2PKH output to a funding input', async () => {
    await expect(resolveFundingInputs(chain, [{ txid: source.txid, vout: 0 }])).resolves.toEqual([
      { txid: source.txid, vout: 0, satoshis: 50_000n, lockingBytecodeHex: SHORT_BYTECODE },
    ]);
  });

  it('rejects a token output', async () => {
    await expect(resolveFundingInputs(chain, [{ txid: source.txid, vout: 1 }])).rejects.toThrow(
      /carries a CashToken/,
    );
  });

  it('rejects a non-P2PKH output', async () => {
    await expect(resolveFundingInputs(chain, [{ txid: source.txid, vout: 2 }])).rejects.toThrow(
      /not a P2PKH output/,
    );
  });

  it('rejects a spent output', async () => {
    await expect(resolveFundingInputs(chain, [{ txid: source.txid, vout: 3 }])).rejects.toThrow(
      /already spent or unknown/,
    );
  });

  it('rejects a duplicate outpoint and a missing output index', async () => {
    await expect(
      resolveFundingInputs(chain, [
        { txid: source.txid, vout: 0 },
        { txid: source.txid, vout: 0 },
      ]),
    ).rejects.toThrow(/Duplicate funding outpoint/);
    await expect(resolveFundingInputs(chain, [{ txid: source.txid, vout: 4 }])).rejects.toThrow(
      /has no output 4/,
    );
  });
});
