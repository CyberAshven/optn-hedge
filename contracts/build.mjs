// Compiles the covenants of this directory with the pinned cashc and writes what crates/optn-core uses at runtime.
// `--check` recompiles and fails if the committed output differs.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { compileString } from 'cashc';
import { asmToBytecode } from '@cashscript/utils';
import { binToHex } from '@bitauth/libauth';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..');
const inContracts = (name) => path.join(here, name);
const rustCode = (name) => path.join(repo, 'crates/optn-core/src', name);
const anyhedgePath = path.join(repo, 'vendor/anyhedge-contracts/contracts/v0.12/artifact.json');

const read = (file) => fs.readFileSync(file, 'utf8');
const json = (value) => `${JSON.stringify(value, null, 2)}\n`;

function compile(source) {
  // `updatedAt` changes on every run; everything else is a function of the source and the compiler version.
  const { updatedAt: _updatedAt, ...artifact } = compileString(source);
  return { artifact, code: binToHex(asmToBytecode(artifact.bytecode)) };
}

const anyhedgeCode = binToHex(asmToBytecode(JSON.parse(read(anyhedgePath)).bytecode));
const offerSource = read(inContracts('offer.template.cash')).replace('__ANYHEDGE_CODE__', `0x${anyhedgeCode}`);
const offer = compile(offerSource);
const option = compile(read(inContracts('option.cash')));
const faucet = compile(read(inContracts('faucet.cash')));

const files = [
  [rustCode('anyhedge_v012.hex'), `${anyhedgeCode}\n`],
  [inContracts('offer.artifact.json'), json(offer.artifact)],
  [rustCode('offer_covenant.hex'), `${offer.code}\n`],
  [inContracts('option.artifact.json'), json(option.artifact)],
  [rustCode('option_covenant.hex'), `${option.code}\n`],
  [inContracts('faucet.artifact.json'), json(faucet.artifact)],
  [rustCode('faucet_covenant.hex'), `${faucet.code}\n`],
];
const bytes = (code) => `${code.length / 2} bytes`;
const sizes = `offer ${bytes(offer.code)}, option ${bytes(option.code)}, faucet ${bytes(faucet.code)}`;

if (process.argv.includes('--check')) {
  const stale = files.filter(([file, text]) => !fs.existsSync(file) || read(file) !== text);
  if (stale.length > 0) {
    const names = stale.map(([file]) => path.relative(repo, file)).join(', ');
    console.error(`Out of date: ${names}. Run npm run build in contracts/.`);
    process.exit(1);
  }
  console.log(`The covenants match their sources (${sizes}).`);
} else {
  for (const [file, text] of files) fs.writeFileSync(file, text);
  console.log(`Wrote the covenants (${sizes}).`);
}
