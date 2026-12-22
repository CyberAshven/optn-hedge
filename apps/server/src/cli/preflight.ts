import { buildOptnUsdOracleEntries, buildOracleCatalog, fetchChainlinkPrice } from '@optn-hedge/shared';
import { loadServerConfig } from '../config.js';
import { ElectrumChainClient, createElectrumNetworkProvider } from '../services/chainClient.js';
import { RustMatchEngine } from '../services/matchEngine.js';
import { OracleService } from '../services/oracleService.js';
import { runPreflight } from '../services/preflight.js';

const TIMEOUT_MS = 20_000;

/** Rejects a call to an outside service that does not answer. */
function withTimeout<T>(work: Promise<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`no answer in ${TIMEOUT_MS / 1000} seconds`)), TIMEOUT_MS);
    work.then(resolve, reject).finally(() => clearTimeout(timer));
  });
}

async function main(): Promise<void> {
  const config = loadServerConfig();
  const oracles = buildOracleCatalog(
    config.optnOraclePublicKeys.length > 0 && config.optnOracleEndingTimestamp
      ? buildOptnUsdOracleEntries(config.optnOraclePublicKeys, config.optnOracleEndingTimestamp)
      : [],
  );
  const oracleService = new OracleService({
    primaryUrl: config.primaryOracleRelayUrl,
    backupUrl: config.backupOracleRelayUrl,
    fallbackUrl: config.fallbackOracleRelayUrl,
    catalog: oracles,
  });
  const servers = config.electrumServers === null ? [] : config.electrumServers.length ? config.electrumServers : [''];
  const checks = await runPreflight(config, {
    chains: servers.map((server) => {
      const client = new ElectrumChainClient(
        createElectrumNetworkProvider(config.bchNetwork, server ? [server] : []),
      );
      return {
        server: server || 'default',
        client: {
          getBlockHeight: () => withTimeout(client.getBlockHeight()),
          getMedianTimePast: () => withTimeout(client.getMedianTimePast()),
        },
      };
    }),
    oracles,
    latestTick: (publicKey) => withTimeout(oracleService.getOrFetchLatestTick(publicKey)),
    fetchReference:
      config.chainlinkRpcUrls.length > 0 ? () => fetchChainlinkPrice({ rpcUrls: config.chainlinkRpcUrls }) : null,
    engine: config.matchEngineBinary ? new RustMatchEngine(config.matchEngineBinary) : null,
  });
  for (const { name, level, detail } of checks) console.log(`${level.toUpperCase().padEnd(4)} ${name}: ${detail}`);
  const failed = checks.filter((check) => check.level === 'fail').length;
  const warned = checks.filter((check) => check.level === 'warn').length;
  console.log(`\n${failed} failed, ${warned} to read, ${checks.length - failed - warned} ok`);
  process.exit(failed > 0 ? 1 : 0);
}

main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(2);
});
