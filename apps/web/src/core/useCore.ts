import { useEffect, useState } from 'react';
import { loadCore, type Core } from './core';

interface CoreState {
  core: Core | null;
  /** Why the core did not load. */
  problem: string | null;
}

/** The core, once it is loaded. */
export function useCore(): CoreState {
  const [state, setState] = useState<CoreState>({ core: null, problem: null });
  useEffect(() => {
    loadCore().then(
      (core) => setState({ core, problem: null }),
      (error: unknown) => setState({ core: null, problem: error instanceof Error ? error.message : String(error) }),
    );
  }, []);
  return state;
}
