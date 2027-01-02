// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

// Every source file names its licence and NOTICE. The AGPL asks for that where a work has additional terms (section 7).
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const LINES = [
  'SPDX-License-Identifier: AGPL-3.0-or-later',
  'Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.',
];
const files = execFileSync('git', ['ls-files', '*.rs', '*.ts', '*.mts', '*.mjs', '*.cash', '*.sh', ':!vendor'], { encoding: 'utf8' });
const sources = files.trim().split('\n');
const without = sources.filter((file) => {
  const top = readFileSync(file, 'utf8').split('\n', 3);
  return !LINES.every((line) => top.some((each) => each.replace(/^(\/\/|#) /, '') === line));
});
if (without.length > 0) {
  console.error(`These files need the two lines about the licence at the top:\n  ${without.join('\n  ')}`);
  process.exit(1);
}
console.log(`All ${sources.length} source files name their licence.`);
