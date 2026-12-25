import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import {
  type AuthenticationInstructionPush,
  type HdPrivateNodeValid,
  type Output,
  type TransactionCommon,
  binToHex,
  decodeAuthenticationInstructions,
  decodeTransaction,
  deriveHdPath,
  deriveHdPrivateNodeChild,
  deriveHdPrivateNodeFromSeed,
  deriveHdPublicNode,
  encodeDataPush,
  encodeHdPublicKey,
  encodeLockingBytecodeP2pkh,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash160,
  hash256,
  hexToBin,
  secp256k1,
} from '@bitauth/libauth';
import {
  type ProtocolMessage,
  type RelayClient,
  type SignTransactionRequest,
  type WalletReadyMessage,
  type WalletRelayResult,
  RelayMsgAction,
  initiateWalletRelay,
  isSignCancelMessage,
  isSignTransactionRequest,
  toBigInt,
  toUint8Array,
} from '@wizardconnect/core';
import { p2pkhAddress } from '../../../apps/web/src/wallet/wizardConnect';
import { KEYS, log, ok } from './common.mts';

// The relay library writes a line about every message.
console.log = console.info = () => undefined;

export interface Key {
  privateKey: Uint8Array;
  publicKey: Uint8Array;
}

export interface Spend {
  transaction: TransactionCommon;
  /** What the inputs spend, in their order. */
  sourceOutputs: Output[];
}

/** A source output as it comes over the relay. */
interface RelayedOutput {
  valueSatoshis: string;
  lockingBytecode: string;
  unlockingBytecode: string;
  token?: { category: string; amount: string };
  contract?: { artifact?: { contractName?: string } };
}

/** All inputs with the coins they spend, and all outputs. */
const SIGHASH = Uint8Array.of(0x61);

export const keyOf = (privateKey: Uint8Array): Key => ({
  privateKey,
  publicKey: ok(secp256k1.derivePublicKeyCompressed(privateKey)),
});

function signature({ transaction, sourceOutputs }: Spend, inputIndex: number, covered: Uint8Array, key: Key) {
  const message = generateSigningSerializationBCH(
    { inputIndex, sourceOutputs, transaction },
    { coveredBytecode: covered, signingSerializationType: SIGHASH },
  );
  return flattenBinArray([ok(secp256k1.signMessageHashSchnorr(key.privateKey, hash256(message))), SIGHASH]);
}

/** Signs for an ordinary coin of `key`. */
export function unlockP2pkh(spend: Spend, inputIndex: number, key: Key): Uint8Array {
  const { lockingBytecode } = spend.sourceOutputs[inputIndex];
  if (binToHex(lockingBytecode) !== binToHex(encodeLockingBytecodeP2pkh(hash160(key.publicKey)))) {
    throw new Error(`Input ${inputIndex} is not a coin of this key.`);
  }
  return flattenBinArray([
    encodeDataPush(signature(spend, inputIndex, lockingBytecode, key)),
    encodeDataPush(key.publicKey),
  ]);
}

/** Puts a signature and the key where a contract input leaves room for them. */
function fillContractInput(spend: Spend, inputIndex: number, key: Key, source: RelayedOutput): Uint8Array {
  if (!source.contract?.artifact?.contractName) throw new Error(`Input ${inputIndex} does not name its contract.`);
  const unlocking = binToHex(toUint8Array(source.unlockingBytecode));
  const room = { signature: `41${'00'.repeat(65)}`, publicKey: `21${'00'.repeat(33)}` };
  if (!unlocking.includes(room.signature)) throw new Error(`Input ${inputIndex} has no room for a signature.`);
  const pushes = decodeAuthenticationInstructions(hexToBin(unlocking)) as AuthenticationInstructionPush[];
  const redeemScript = pushes.at(-1)?.data;
  if (!redeemScript) throw new Error(`Input ${inputIndex} has no redeem script.`);
  return hexToBin(
    unlocking
      .replace(room.signature, `41${binToHex(signature(spend, inputIndex, redeemScript, key))}`)
      .replace(room.publicKey, `21${binToHex(key.publicKey)}`),
  );
}

const accountOf = (seed: Uint8Array): HdPrivateNodeValid =>
  deriveHdPath(deriveHdPrivateNodeFromSeed(seed), "m/44'/145'/0'");

/** A wallet with test coins. It pairs with the page over the public relay and signs, as a wallet on a phone does. */
export class Wallet {
  signatures = 0;

  private constructor(
    readonly name: string,
    private readonly account: HdPrivateNodeValid,
    private readonly prefix: 'bchtest' | 'bitcoincash' = 'bchtest',
  ) {}

  /** A wallet with mainnet addresses that is gone when the script ends, and with it everything on them. */
  static forNothing(name: string): Wallet {
    return new Wallet(name, accountOf(randomBytes(32)), 'bitcoincash');
  }

  /** Makes the wallet if there is none of that name. */
  static load(name: string): Wallet {
    const file = `${KEYS}/e2e-${name}.json`;
    if (!fs.existsSync(file)) {
      fs.mkdirSync(KEYS, { recursive: true, mode: 0o700 });
      fs.writeFileSync(file, JSON.stringify({ seed: binToHex(randomBytes(32)) }), { mode: 0o600 });
    }
    const { seed } = JSON.parse(fs.readFileSync(file, 'utf8')) as { seed: string };
    return new Wallet(name, accountOf(hexToBin(seed)));
  }

  private chain(path: string): HdPrivateNodeValid {
    return deriveHdPrivateNodeChild(this.account, path === 'receive' ? 0 : 1);
  }

  key(path: string, index: number): Key {
    return keyOf(deriveHdPrivateNodeChild(this.chain(path), index).privateKey);
  }

  address(path: string, index: number): string {
    return p2pkhAddress(this.key(path, index).publicKey, this.prefix);
  }

  /** Pairs with the page that shows `uri`, and signs all it asks for. */
  pair(uri: string): void {
    const known = new WeakSet<RelayClient>();
    const relay = initiateWalletRelay(
      ({ client, status }) => {
        if (status.status !== 'connected' || known.has(client)) return;
        known.add(client);
        const introduce = (): void => void client.relay(this.introduction(relay));
        introduce();
        // The page may not listen yet. It answers as soon as it hears this.
        const again = setInterval(introduce, 3_000);
        client.once('message', () => clearInterval(again));
        client.on('message', (message) => void this.answer(client, message));
      },
      { uri, walletPrivateKey: randomBytes(32) },
    );
  }

  private introduction({ walletPublicKey, secret }: WalletRelayResult): WalletReadyMessage {
    const paths = ['receive', 'change'].map((name) => ({
      name,
      xpub: encodeHdPublicKey({ network: 'testnet', node: deriveHdPublicNode(this.chain(name)) }).hdPublicKey,
    }));
    return {
      action: RelayMsgAction.WalletReady,
      time: Math.floor(Date.now() / 1000),
      wallet_name: `Test wallet ${this.name}`,
      wallet_icon: '',
      dapp_discovered: false,
      supported_protocols: ['hdwalletv1'],
      session: { hdwalletv1: { paths } },
      public_key: binToHex(walletPublicKey),
      secret,
    };
  }

  private async answer(client: RelayClient, message: ProtocolMessage): Promise<void> {
    const time = Math.floor(Date.now() / 1000);
    if (message.action === RelayMsgAction.Ping) await client.relay({ action: RelayMsgAction.Pong, time });
    if (isSignCancelMessage(message)) log(`[${this.name}] the page took back a request: ${message.reason}`);
    if (!isSignTransactionRequest(message)) return;
    const answer = { action: RelayMsgAction.SignTransactionResponse, time, sequence: message.sequence };
    try {
      const signedTransaction = this.sign(message);
      await client.relay({ ...answer, signedTransaction } as ProtocolMessage);
    } catch (error) {
      log(`[${this.name}] does not sign: ${String(error)}`);
      await client.relay({ ...answer, signedTransaction: '', error: String(error) } as ProtocolMessage);
    }
  }

  /** Signs the inputs that the request names. */
  sign({ transaction: request, inputPaths }: Pick<SignTransactionRequest, 'transaction' | 'inputPaths'>): string {
    const relayed = request.sourceOutputs as unknown as RelayedOutput[];
    const transaction = ok(decodeTransaction(hexToBin(request.transaction as string)));
    const sourceOutputs = relayed.map(({ valueSatoshis, lockingBytecode, token }) => ({
      valueSatoshis: toBigInt(valueSatoshis),
      lockingBytecode: toUint8Array(lockingBytecode),
      ...(token && { token: { category: toUint8Array(token.category), amount: toBigInt(token.amount) } }),
    }));
    const spend = { transaction, sourceOutputs };
    for (const [index, path, addressIndex] of inputPaths) {
      const [input, key] = [transaction.inputs[index], this.key(path, addressIndex)];
      input.unlockingBytecode =
        input.unlockingBytecode.length === 0
          ? unlockP2pkh(spend, index, key)
          : fillContractInput(spend, index, key, relayed[index]);
    }
    this.signatures += 1;
    log(`[${this.name}] signed: ${request.userPrompt ?? ''}`);
    return binToHex(encodeTransaction(transaction));
  }
}
