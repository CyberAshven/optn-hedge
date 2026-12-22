import fs from 'node:fs/promises';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import {
  DEFAULT_ORACLE_RELAY_URL,
  resolveOptnHedgeFeeConfig,
  type MatchedContract,
} from '@optn-hedge/shared';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import {
  ElectrumChainClient,
  createElectrumNetworkProvider,
  type BchNetwork,
} from '../services/chainClient.js';
import { OracleService } from '../services/oracleService.js';
import { SettlementWatcher } from '../services/settlementWatcher.js';
import { StateStore } from '../store.js';

const USAGE = `Usage: optn-settle <contract.json> [--broadcast] [--network mainnet|chipnet]
                   [--electrum host:port[:scheme],...] [--relay https://oracle.relay]

Settles an OPTN Hedge contract without the OPTN server. <contract.json> is the
contract object returned by GET /api/v1/contracts/:address (or {"contract": ...}).
Without --broadcast it only reports what it found.`;

interface CliOptions {
  file: string;
  broadcast: boolean;
  network: BchNetwork;
  electrum: string[];
  relay: string;
}

function parseArgs(argv: string[]): CliOptions {
  const options: CliOptions = {
    file: '',
    broadcast: false,
    network: 'mainnet',
    electrum: [],
    relay: DEFAULT_ORACLE_RELAY_URL,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      const next = argv[i + 1];
      if (!next) throw new Error(`${arg} needs a value.\n\n${USAGE}`);
      i += 1;
      return next;
    };
    if (arg === '--broadcast') options.broadcast = true;
    else if (arg === '--network') {
      const network = value();
      if (network !== 'mainnet' && network !== 'chipnet') throw new Error(USAGE);
      options.network = network;
    } else if (arg === '--electrum') options.electrum = value().split(',').filter(Boolean);
    else if (arg === '--relay') options.relay = value();
    else if (arg === '--help' || arg === '-h') throw new Error(USAGE);
    else if (!options.file) options.file = arg;
    else throw new Error(`Unexpected argument ${arg}.\n\n${USAGE}`);
  }
  if (!options.file) throw new Error(USAGE);
  return options;
}

async function main(): Promise<void> {
  const options = parseArgs(process.argv.slice(2));
  const parsed = JSON.parse(await fs.readFile(options.file, 'utf8')) as
    | MatchedContract
    | { contract: MatchedContract };
  const input = 'contract' in parsed ? parsed.contract : parsed;

  const provider = createElectrumNetworkProvider(options.network, options.electrum);
  const store = new StateStore(':memory:');
  await store.init();
  // Restart from the funding step so nothing in the file is taken on trust.
  await store.saveContract({
    ...input,
    // Fees were paid by the funding transaction; paying out does not depend on them.
    devFeeOutputs: [],
    status: 'awaiting_funding',
    createdAt: Date.now(),
    fundingTxId: undefined,
    fundingOutputIndex: undefined,
    fundingSatoshis: undefined,
    settlementEvaluation: undefined,
    settlementScanSequence: undefined,
  });

  const watcher = new SettlementWatcher({
    store,
    oracleService: new OracleService({ primaryUrl: null, fallbackUrl: options.relay }),
    anyhedgeService: new AnyHedgeService(
      resolveOptnHedgeFeeConfig(undefined, false),
      new AnyHedgeManager({ networkProvider: provider }),
    ),
    chain: new ElectrumChainClient(provider),
    autoBroadcast: options.broadcast,
    scanPageSize: 500,
  });

  const result = await watcher.checkUntilCaughtUp(input.contractAddress, (contract) => {
    console.error(`Read price messages up to sequence ${contract.settlementScanSequence}.`);
  });
  console.log(
    JSON.stringify(
      {
        contractAddress: result.contractAddress,
        status: result.status,
        fundingTxId: result.fundingTxId ?? null,
        fundingIssue: result.fundingIssue ?? null,
        settlement: result.settlementEvaluation ?? null,
        settlementTxId: result.settlementTxId ?? null,
        settlementType: result.settlementType ?? null,
        settlementError: result.settlementError ?? null,
      },
      null,
      2,
    ),
  );
  process.exit(result.settlementError ? 1 : 0);
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(2);
});
