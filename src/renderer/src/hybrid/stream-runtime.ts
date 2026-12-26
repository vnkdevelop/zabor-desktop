import { connectNativeStreams, type StreamConnectionDependencies } from './stream-connection.ts';
import { registerStreamConnectionResync } from './stream-adapter.ts';
import { streamError } from './stream-contract.ts';

let installed: symbol | null = null;

export interface StreamRuntimeDependencies extends Omit<StreamConnectionDependencies, 'listen'> {
  listenAccount: (changed: () => void) => () => void;
  listenVisibility: (changed: () => void) => () => void;
}

export async function installStreamRuntime(dependencies: StreamRuntimeDependencies): Promise<() => Promise<void>> {
  if (installed) throw streamError('native-stream-runtime-unavailable');
  const owner = Symbol();
  installed = owner;
  const connection = await connectNativeStreams({ ...dependencies, listen: async changed => dependencies.listenAccount(changed) });
  const unregisterResync = registerStreamConnectionResync(connection.resync);
  let disposeVisibility: () => void;
  try { disposeVisibility = dependencies.listenVisibility(connection.visibilityChanged); }
  catch (error) { unregisterResync(); await connection.close(); if (installed === owner) installed = null; throw error; }
  let cleanup: Promise<void> | null = null;
  return () => {
    if (cleanup) return cleanup;
    unregisterResync();
    disposeVisibility();
    cleanup = connection.close().then(() => { if (installed === owner) installed = null; });
    return cleanup;
  };
}
