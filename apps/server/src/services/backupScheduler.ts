import fs from 'node:fs';
import path from 'node:path';
import type { StateStore } from '../store.js';

const BACKUP_PREFIX = 'optn-hedge-';
const BACKUP_SUFFIX = '.db';

/** `optn-hedge-20261212T081500Z.db`: sortable by name, one file per run. */
export function backupFileName(atMs: number): string {
  const stamp = new Date(atMs).toISOString().replace(/[-:]/g, '').replace(/\.\d{3}/, '');
  return `${BACKUP_PREFIX}${stamp}${BACKUP_SUFFIX}`;
}

function isBackupFile(name: string): boolean {
  return name.startsWith(BACKUP_PREFIX) && name.endsWith(BACKUP_SUFFIX);
}

/** Deletes the oldest backup files so that at most `keep` remain. Returns the deleted names. */
export function pruneBackups(dir: string, keep: number): string[] {
  const files = fs.readdirSync(dir).filter(isBackupFile).sort();
  const excess = files.slice(0, Math.max(0, files.length - keep));
  for (const name of excess) fs.rmSync(path.join(dir, name), { force: true });
  return excess;
}

/**
 * Online SQLite backups on a timer. Each run writes a new file and then prunes,
 * so a failed run never removes an older good copy. Copy the directory off the
 * machine as well; a backup on the same disk does not survive a disk failure.
 */
export class BackupScheduler {
  private timer: NodeJS.Timeout | null = null;
  private running: Promise<string> | null = null;

  constructor(
    private readonly store: StateStore,
    private readonly dir: string,
    private readonly intervalMs: number,
    private readonly keep: number,
    private readonly now: () => number = Date.now,
  ) {}

  /** Takes one backup now (runs are never concurrent). Returns the file path. */
  async runOnce(): Promise<string> {
    if (this.running) return this.running;
    this.running = (async () => {
      fs.mkdirSync(this.dir, { recursive: true });
      const target = path.join(this.dir, backupFileName(this.now()));
      const partial = `${target}.partial`;
      await this.store.backupTo(partial);
      fs.renameSync(partial, target);
      pruneBackups(this.dir, this.keep);
      return target;
    })();
    try {
      return await this.running;
    } finally {
      this.running = null;
    }
  }

  start(): void {
    if (this.timer) return;
    const tick = () => {
      this.runOnce().catch((error) => {
        console.error('Database backup failed:', error);
      });
    };
    tick();
    this.timer = setInterval(tick, this.intervalMs);
    this.timer.unref();
  }

  /** Stops the timer and waits for a backup in progress. */
  async stop(): Promise<void> {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    if (this.running) await this.running.catch(() => undefined);
  }
}
