import { readRcCleanup, readRcProjection, sameRcContext, type RcContext } from './rc-contract.ts';
import { acceptNativeRemoteControl, bindNativeRemoteControl, nativeRemoteControlState, releaseNativeRemoteControl } from './rc-adapter';

interface AccountOwner { generation: number; owner: string }
export interface RcRuntimeDependencies {
  invoke(command: string, args: Record<string, unknown>): Promise<unknown>;
  account(): AccountOwner | null;
  hidden(): boolean;
  listenAccount(changed: () => void): () => void;
  listenNativeChanges(changed: () => void): () => void;
  listenVisibility(changed: () => void): () => void;
  schedule(callback: () => void): number;
  cancel(handle: number): void;
  failure(error: unknown): void;
}

let installed = false;
let resyncInstalledRuntime: (() => Promise<void>) | null = null;

export function resyncNativeRcRuntime(): Promise<void> {
  return resyncInstalledRuntime?.() ?? Promise.resolve();
}

export async function installNativeRcRuntime(dependencies: RcRuntimeDependencies): Promise<() => Promise<void>> {
  if (installed) throw new Error('native-rc-runtime-already-installed');
  installed = true;
  let stopped = false;
  let failed = false;
  let dirty = false;
  let pending: Promise<void> | null = null;
  let revocation: Promise<void> | null = null;
  let authority: RcContext | null = null;
  let retry: number | null = null;
  const owns = (context: RcContext, account: AccountOwner | null) =>
    account?.generation === context.accountGeneration && account.owner === context.owner;
  const current = (context: RcContext) => {
    return !stopped && !failed && !dependencies.hidden() && !!authority && sameRcContext(context, authority)
      && owns(context, dependencies.account());
  };
  const closeUninstalled = async (value: unknown) => {
    if (value === null) return;
    const projection = readRcProjection(value);
    readRcCleanup(await dependencies.invoke('rc_close_view', { context: projection.context }), projection.context);
  };
  const pump = async (retries: number) => {
    while (dirty && !stopped && !failed) {
      dirty = false;
      if (revocation) { await revocation; revocation = null; }
      const account = dependencies.account();
      if (!account) {
        authority = null;
        await releaseNativeRemoteControl();
        continue;
      }
      if (dependencies.hidden()) continue;
      let value: unknown;
      try { value = await dependencies.invoke('rc_state', { generation: account.generation, owner: account.owner }); }
      catch (error) {
        const code = typeof error === 'string' ? error : (error as { code?: string; message?: string })?.code ?? (error as Error)?.message;
        if (code === 'rc-stale' || code === 'rc-queue-full' || code === 'rc-prerequisite') {
          if (!stopped && retries < 8 && retry === null) {
            retry = dependencies.schedule(() => {
              retry = null;
              if (!stopped && !failed && !dependencies.hidden() && dependencies.account()) void resync(retries + 1).catch(() => undefined);
            });
          }
          const bound = nativeRemoteControlState();
          if (bound && owns(bound.context, dependencies.account()) && !bound.target) break;
          authority = null;
          if (bound) await releaseNativeRemoteControl();
          break;
        }
        throw error;
      }
      if (retry !== null) { dependencies.cancel(retry); retry = null; }
      const latest = dependencies.account();
      if (stopped || failed || revocation || latest?.generation !== account.generation || latest.owner !== account.owner) {
        authority = null;
        if (nativeRemoteControlState()) await releaseNativeRemoteControl();
        await closeUninstalled(value);
        dirty = !stopped && !failed;
        continue;
      }
      if (dependencies.hidden()) {
        if (value !== null && readRcProjection(value).target) await closeUninstalled(value);
        continue;
      }
      if (value === null) {
        authority = null;
        await releaseNativeRemoteControl();
        continue;
      }
      const projection = readRcProjection(value);
      if (projection.context.accountGeneration !== account.generation || projection.context.owner !== account.owner) {
        await closeUninstalled(projection);
        throw new Error('stale-native-rc-context');
      }
      const previous = nativeRemoteControlState();
      if (previous && sameRcContext(previous.context, projection.context)) {
        authority = projection.context;
        acceptNativeRemoteControl(projection);
      } else {
        authority = null;
        try { await releaseNativeRemoteControl(); }
        catch (error) { await closeUninstalled(projection); throw error; }
        const latest = dependencies.account();
        const retired = stopped || !owns(projection.context, latest);
        if (retired || dependencies.hidden()) {
          if (retired || projection.target) await closeUninstalled(projection);
          dirty = !stopped;
          continue;
        }
        authority = projection.context;
        try { bindNativeRemoteControl(projection, current); }
        catch (error) { authority = null; await closeUninstalled(projection); throw error; }
      }
    }
  };
  const resync = (retryCount = 0): Promise<void> => {
    if (stopped || failed) return Promise.resolve();
    dirty = true;
    if (pending) return pending;
    const task = pump(retryCount).catch(async error => {
      failed = true;
      authority = null;
      dependencies.failure(error);
      await releaseNativeRemoteControl();
      throw error;
    }).finally(() => {
      if (pending !== task) return;
      pending = null;
      if (dirty && !stopped && !failed) void resync().catch(() => undefined);
    });
    pending = task;
    return task;
  };
  const wake = () => {
    if (authority && (!owns(authority, dependencies.account()) || (dependencies.hidden() && nativeRemoteControlState()?.target))) {
      authority = null;
      revocation = releaseNativeRemoteControl();
      void revocation.catch(() => undefined);
    }
    void resync().catch(() => undefined);
  };
  let unlistenAccount = () => {};
  let unlistenNativeChanges = () => {};
  let unlistenVisibility = () => {};
  try {
    unlistenNativeChanges = dependencies.listenNativeChanges(wake);
    unlistenAccount = dependencies.listenAccount(wake);
    unlistenVisibility = dependencies.listenVisibility(wake);
    await resync();
    resyncInstalledRuntime = resync;
  } catch (error) {
    stopped = true; unlistenAccount(); unlistenNativeChanges(); unlistenVisibility();
    if (retry !== null) dependencies.cancel(retry);
    await releaseNativeRemoteControl(); installed = false; throw error;
  }
  let cleanup: Promise<void> | null = null;
  return () => {
    if (cleanup) return cleanup;
    stopped = true;
    resyncInstalledRuntime = null;
    dirty = false;
    authority = null;
    unlistenAccount(); unlistenNativeChanges(); unlistenVisibility();
    if (retry !== null) dependencies.cancel(retry);
    const release = releaseNativeRemoteControl();
    cleanup = Promise.allSettled([release, pending, revocation]).then(results => {
      const rejected = results.find((result): result is PromiseRejectedResult => result.status === 'rejected');
      if (rejected) throw rejected.reason;
      installed = false;
    });
    return cleanup;
  };
}
