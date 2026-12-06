import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const root = process.cwd();
const problems = [];

const lockPath = join(root, 'package-lock.json');
if (existsSync(lockPath)) {
  const lock = readFileSync(lockPath, 'utf8');
  if (/github\.com/i.test(lock)) {
    problems.push('package-lock.json references github.com');
  }
  if (/git\+/i.test(lock)) {
    problems.push('package-lock.json contains a git+ dependency');
  }
}

const vendorDir = join(root, 'vendor');
for (const name of readdirSync(vendorDir)) {
  const dir = join(vendorDir, name);
  const pkgPath = join(dir, 'package.json');
  if (!existsSync(pkgPath)) continue;

  if (existsSync(join(dir, 'package-lock.json'))) {
    problems.push(`vendor/${name}/package-lock.json must not be committed`);
  }

  const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
  for (const field of ['dependencies', 'devDependencies', 'optionalDependencies']) {
    for (const [dep, spec] of Object.entries(pkg[field] ?? {})) {
      if (/github\.com/i.test(spec) || /^git\+/i.test(spec)) {
        problems.push(`vendor/${name}/package.json ${field}.${dep} = ${spec}`);
      }
    }
  }
}

if (problems.length > 0) {
  console.error('No-GitHub check failed:');
  for (const problem of problems) console.error(`  - ${problem}`);
  process.exit(1);
}

console.log('No-GitHub check passed: all General Protocols code resolves inside vendor/.');
