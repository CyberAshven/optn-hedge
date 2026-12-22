// Regenerates keys.json from libauth (the library the server uses), so the
// Rust core is checked byte for byte against it. Test keys only.
//   node --import tsx crates/optn-core/tests/vectors/generate-keys.mts
import fs from 'node:fs';
import {
  binToHex,
  createVirtualMachineBCH2023,
  encodeCashAddress,
  encodePrivateKeyWif,
  encodeTransaction,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  secp256k1,
} from '@bitauth/libauth';
import { fundingInputsSigningDigest } from '../../../../packages/shared/src/series.ts';

const secret = hexToBin('11'.repeat(32));
const pubkey = secp256k1.derivePublicKeyCompressed(secret) as Uint8Array;
const pkh = hash160(pubkey);
const lock = Uint8Array.from([0x76, 0xa9, 0x14, ...pkh, 0x88, 0xac]);
const otherLock = Uint8Array.from([0xaa, 0x20, ...hash256(Uint8Array.of(1)), 0x87]); // P2SH32
const opReturn = Uint8Array.from([0x6a, 0x04, 0x6f, 0x70, 0x74, 0x6e]);

const sourceOutputs = [
  { lockingBytecode: lock, valueSatoshis: 150_000n },
  { lockingBytecode: otherLock, valueSatoshis: 90_000n },
  { lockingBytecode: lock, valueSatoshis: 7_777n },
];
const transaction = {
  version: 2,
  locktime: 0,
  inputs: [
    { outpointTransactionHash: hexToBin('ab'.repeat(32)), outpointIndex: 1, sequenceNumber: 0, unlockingBytecode: new Uint8Array() },
    { outpointTransactionHash: hexToBin('cd'.repeat(32)), outpointIndex: 0, sequenceNumber: 0xffffffff, unlockingBytecode: Uint8Array.of(0x51) },
    { outpointTransactionHash: hexToBin('ef'.repeat(32)), outpointIndex: 7, sequenceNumber: 0, unlockingBytecode: new Uint8Array() },
  ],
  outputs: [
    { lockingBytecode: otherLock, valueSatoshis: 200_000n },
    { lockingBytecode: lock, valueSatoshis: 40_000n },
    { lockingBytecode: opReturn, valueSatoshis: 0n },
  ],
};

const sighash = (inputIndex: number) =>
  hash256(
    generateSigningSerializationBCH(
      { inputIndex, sourceOutputs, transaction },
      { coveredBytecode: lock, signingSerializationType: Uint8Array.of(0x41) },
    ),
  );
const sign = (inputIndex: number) => {
  const der = secp256k1.signMessageHashDER(secret, sighash(inputIndex)) as Uint8Array;
  const sig = Uint8Array.from([...der, 0x41]);
  return Uint8Array.from([sig.length, ...sig, 33, ...pubkey]);
};
const signed = {
  ...transaction,
  inputs: transaction.inputs.map((input, i) => (i === 1 ? input : { ...input, unlockingBytecode: sign(i) })),
};
// Inputs 0 and 2 must verify in the BCH VM (input 1 is a stand-in for the other side).
const vm = createVirtualMachineBCH2023();
for (const inputIndex of [0, 2]) {
  const result = vm.stateSuccess(vm.evaluate({ inputIndex, sourceOutputs, transaction: signed }));
  if (result !== true) throw new Error(`input ${inputIndex} does not verify: ${result}`);
}

const fundingArgs = {
  contractAddress: 'bchtest:pvfgn990khpq50qf2zky779d6psx7szm4njt6pew22amta975wptk8uu7ayd5',
  side: 'long' as const,
  outpoints: [`${'ab'.repeat(32)}:1`, `${'ef'.repeat(32)}:7`],
  changeAddress: encodeCashAddress({ prefix: 'bchtest', type: 'p2pkh', payload: pkh }).address,
};

const vectors = {
  secretHex: binToHex(secret),
  wifChipnet: encodePrivateKeyWif(secret, 'testnet'),
  wifMainnet: encodePrivateKeyWif(secret, 'mainnet'),
  publicKeyHex: binToHex(pubkey),
  addressChipnet: encodeCashAddress({ prefix: 'bchtest', type: 'p2pkh', payload: pkh }).address,
  addressMainnet: encodeCashAddress({ prefix: 'bitcoincash', type: 'p2pkh', payload: pkh }).address,
  unsignedTxHex: binToHex(encodeTransaction(transaction)),
  inputValues: sourceOutputs.map((o) => o.valueSatoshis.toString()),
  sighashInput0Hex: binToHex(sighash(0)),
  sighashInput2Hex: binToHex(sighash(2)),
  signedTxHex: binToHex(encodeTransaction(signed)),
  funding: { ...fundingArgs, digestHex: binToHex(fundingInputsSigningDigest(fundingArgs)) },
};
fs.writeFileSync(new URL('./keys.json', import.meta.url), `${JSON.stringify(vectors, null, 2)}\n`);
console.log('wrote keys.json');
