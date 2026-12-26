import { readStreamSnapshot, sameStreamContext, streamError, validStreamContext, type StreamContext } from './stream-contract.ts';
import { installStreamAdapter } from './stream-adapter.ts';
import { StreamSession, type StreamDependencies } from './stream-session.ts';

interface AccountOwner { generation: number; owner: string }
export interface StreamConnectionDependencies extends Omit<StreamDependencies, 'current'> {
  account: () => AccountOwner | null;
  listen: (changed: () => void) => Promise<() => void>;
  install?: (session: StreamSession) => () => Promise<void>;
}

export async function connectNativeStreams(dependencies: StreamConnectionDependencies) {
  let stopped = false;
  let dirty = false;
  let pending: Promise<void> | null = null;
  let session: StreamSession | null = null;
  let release: (() => Promise<void>) | null = null;
  let authority: StreamContext | null = null;
  const current = (context: StreamContext) => {
    const owner = dependencies.account();
    return !stopped && owner?.generation === context.accountGeneration && owner.owner === context.owner
      && authority !== null && sameStreamContext(authority, context);
  };
  const closeUninstalled = async (value: unknown, owner: AccountOwner | null) => {
    if (value === null) return;
    const snapshot = readStreamSnapshot(value);
    if (!owner || snapshot.context.accountGeneration !== owner.generation || snapshot.context.owner !== owner.owner) throw streamError('stale-native-stream-context');
    const receipt = await dependencies.invoke<{ context?: unknown; cleanupComplete?: unknown }>('stream_close_view', { context: snapshot.context });
    if (!receipt || !validStreamContext(receipt.context) || !sameStreamContext(receipt.context, snapshot.context) || receipt.cleanupComplete !== true) throw streamError('invalid-native-stream-cleanup-receipt');
  };
  const pump = async () => {
    let transientRetries = 0;
    while (dirty && !stopped) {
      dirty = false;
      const owner = dependencies.account();
      let value: unknown = null;
      if (owner) {
        try {
          value = await dependencies.invoke<unknown>('stream_state', { generation: owner.generation, owner: owner.owner });
          transientRetries = 0;
        } catch (error) {
          const code = typeof error === 'string' ? error : (error as { code?: string; message?: string })?.code ?? (error as Error)?.message;
          if (!stopped && (code === 'stale-native-stream-context' || code === 'native-stream-busy' || code === 'native-stream-unavailable')) {
            if (transientRetries < 20) {
              transientRetries++;
              await new Promise(resolve => setTimeout(resolve, Math.min(50 * transientRetries, 250)));
              if (stopped) return;
              dirty = true;
              continue;
            }
            continue;
          }
          throw error;
        }
      }
      const latest = dependencies.account();
      if (stopped) {
        await closeUninstalled(value, owner);
        return;
      }
      if (latest?.generation !== owner?.generation || latest?.owner !== owner?.owner) {
        if (value !== null && (!authority || !sameStreamContext(authority, readStreamSnapshot(value).context))) await closeUninstalled(value, owner);
        dirty = true;
        continue;
      }
      if (value === null) {
        authority = null;
        if (release) await release();
        release = null; session = null;
        continue;
      }
      const snapshot = readStreamSnapshot(value);
      if (!owner || snapshot.context.accountGeneration !== owner.generation || snapshot.context.owner !== owner.owner) throw streamError('stale-native-stream-context');
      authority = snapshot.context;
      if (session?.state()) {
        if (sameStreamContext(snapshot.context, session.state()!.context)) { session.updateSnapshot(snapshot); continue; }
      }
      if (release) {
        try { await release(); }
        catch (error) { await closeUninstalled(snapshot, owner); throw error; }
      }
      const currentOwner = dependencies.account();
      if (stopped || currentOwner?.generation !== owner.generation || currentOwner.owner !== owner.owner) {
        await closeUninstalled(snapshot, owner);
        if (stopped) return;
        authority = null; release = null; session = null;
        dirty = true;
        continue;
      }
      const created = new StreamSession({ ...dependencies, current }, snapshot);
      try { release = (dependencies.install ?? installStreamAdapter)(created); }
      catch (error) { await created.stop(); throw error; }
      session = created;
    }
  };
  const resync = (): Promise<void> => {
    if (stopped) return Promise.reject(streamError('native-stream-connection-closed'));
    dirty = true;
    if (pending) return pending;
    const task = pump().finally(() => { if (pending === task) pending = null; });
    pending = task;
    return task;
  };
  const unlisten = await dependencies.listen(() => { void resync().catch(dependencies.failure); });
  const retireInstalled = (): Promise<void> => release ? release() : Promise.resolve();
  try { await resync(); } catch (error) { stopped = true; unlisten(); await retireInstalled(); throw error; }
  let closeTask: Promise<void> | null = null;
  return {
    resync,
    visibilityChanged: () => { session?.refreshInterest(); void resync().catch(dependencies.failure); },
    close: (): Promise<void> => {
      if (closeTask) return closeTask;
      stopped = true; dirty = false; unlisten();
      closeTask = (async () => {
        let failed: unknown;
        try { if (pending) await pending; } catch (error) { failed = error; }
        try { if (release) await release(); } catch (error) { failed ??= error; }
        release = null; session = null;
        if (failed) throw failed;
      })();
      return closeTask;
    },
  };
}
