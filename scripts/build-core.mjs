// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

// Builds the Rust core for the web page (crates/optn-wasm) into packages/core/src/optn.wasm.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const target = 'wasm32-unknown-unknown';
execFileSync('cargo', ['build', '--locked', '--profile', 'web', '--target', target, '-p', 'optn-wasm'], {
  cwd: repo,
  stdio: 'inherit',
});
const built = path.resolve(repo, process.env.CARGO_TARGET_DIR ?? 'target', target, 'web/optn_wasm.wasm');
fs.copyFileSync(built, path.join(repo, 'packages/core/src/optn.wasm'));
console.log(`Core for the page: ${fs.statSync(built).size} bytes`);
