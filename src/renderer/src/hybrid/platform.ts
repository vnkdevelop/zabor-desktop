import { inactiveSubscription, prototypeFacade, reportPrototypeError, reportDesktopError } from './prototype';
import type { UpdateInfo, UpdateProgress, UpdateSnapshot } from '../global';
import { HybridUpdateClient } from './hybrid-update-client';

export interface PlatformInfo {
  protocol: number;
  mode: string;
  version: string;
  maximized: boolean;
  minimized: boolean;
  desktop?: { protocol: number; generation: number | null };
}

export interface ProbeInfo extends PlatformInfo {
  videoFrames: number;
  videoSource: 'synthetic' | 'receiver-fixture';
  accountFixture?: boolean;
  persistentFixture?: boolean;
  audioFixture?: boolean;
  streamFixture?: boolean;
  neuralDsp?: boolean;
  receiverStats?: {
    generation: number | null;
    nativeReceived: [number, number, number];
    mailboxReplaced: [number, number, number];
    activeReceivers: [boolean, boolean, boolean];
  } | null;
}

declare global {
  interface Window {
    __TAURI__: {
      core: { invoke: <T>(command: string, args?: Record<string, unknown>) => Promise<T> };
      event: { listen: <T>(event: string, callback: (event: { payload: T }) => void) => Promise<() => void> };
    };
  }
}

let minimized = false;
let desktopHidden = false;
let nativeHidden = false;
const visibilityListeners = new Set<() => void>();

function setMinimized(value: boolean): void {
  if (minimized === value) return;
  minimized = value;
  for (const listener of visibilityListeners) listener();
}

export function subscribeWindowVisibility(listener: () => void): () => void {
  visibilityListeners.add(listener);
  return () => { visibilityListeners.delete(listener); };
}

export function isWindowHidden(): boolean {
  return minimized || desktopHidden || nativeHidden || document.hidden;
}

export function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!window.__TAURI__?.core) return Promise.reject(new Error('tauri-shell-required'));
  return window.__TAURI__.core.invoke<T>(command, args);
}

type DesktopControls = Pick<Window['windowControls'],
  'minimize' | 'maximize' | 'close' | 'quit' | 'getAutoLaunch' | 'setAutoLaunch' | 'getMinimizeToTray' | 'setMinimizeToTray'
  | 'openExternalUrl' | 'getAppVersion' | 'checkForUpdates' | 'getUpdateStatus' | 'startUpdateDownload' | 'cancelUpdateDownload'
  | 'installUpdate' | 'onMaximizeChange' | 'onBeforeQuit' | 'onUpdateAvailable' | 'onUpdateDownloadProgress'
  | 'onUpdateDownloaded' | 'onUpdateError' | 'onUpdateInstalling'>;

export let desktopControls: DesktopControls;

export interface DesktopSnapshot {
  openAtLogin: boolean;
  minimizeToTray: boolean;
  relayOnly: boolean;
  trayReady: boolean;
}

type DesktopInvoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
type DesktopReply = { generation: number; result: { kind: string; settings?: DesktopSnapshot; opened?: boolean } };

function desktopRecord(value: unknown, keys: string[]): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));
}

export class DesktopClient {
  private disposed = false;
  private pendingSnapshot: Promise<DesktopSnapshot> | null = null;

  constructor(private readonly generation: number, private readonly transport: DesktopInvoke) {
    if (!Number.isInteger(generation) || generation < 1 || generation > 0xffffffff) throw new Error('desktop-owner-invalid');
  }

  private async request(action: Record<string, unknown>, kinds: string[]): Promise<DesktopReply['result']> {
    if (this.disposed) throw new Error('desktop-owner-retired');
    const reply = await this.transport<unknown>('desktop_action', { generation: this.generation, request: action });
    if (this.disposed) throw new Error('desktop-owner-retired');
    if (!desktopRecord(reply, ['generation', 'result']) || reply.generation !== this.generation) throw new Error('desktop-receipt-invalid');
    const result = reply.result;
    if (!result || typeof result !== 'object' || Array.isArray(result)) throw new Error('desktop-receipt-invalid');
    const kind = (result as Record<string, unknown>).kind;
    if (typeof kind !== 'string' || !kinds.includes(kind)) throw new Error('desktop-receipt-invalid');
    const withSettings = kind === 'snapshot' || kind === 'saved';
    if (!desktopRecord(result, withSettings ? ['kind', 'settings'] : kind === 'external-opened' ? ['kind', 'opened'] : ['kind'])) throw new Error('desktop-receipt-invalid');
    if (kind === 'external-opened' && typeof result.opened !== 'boolean') throw new Error('desktop-receipt-invalid');
    if (withSettings) {
      const settings = result.settings;
      if (!desktopRecord(settings, ['openAtLogin', 'minimizeToTray', 'relayOnly', 'trayReady'])
        || Object.values(settings).some(value => typeof value !== 'boolean')) throw new Error('desktop-receipt-invalid');
    }
    return result as DesktopReply['result'];
  }

  snapshot(): Promise<DesktopSnapshot> {
    if (this.disposed) return Promise.reject(new Error('desktop-owner-retired'));
    if (this.pendingSnapshot) return this.pendingSnapshot;
    const pending = this.request({ kind: 'snapshot' }, ['snapshot']).then(result => ({ ...result.settings! }));
    this.pendingSnapshot = pending;
    const clear = () => { if (this.pendingSnapshot === pending) this.pendingSnapshot = null; };
    void pending.then(clear, clear);
    return pending;
  }

  async set(kind: 'set-auto-launch' | 'set-minimize-to-tray' | 'set-relay-only', enabled: boolean): Promise<boolean> {
    if (typeof enabled !== 'boolean') throw new Error('desktop-request-invalid');
    this.pendingSnapshot = null;
    const result = await this.request({ kind, enabled }, ['saved']);
    const key = kind === 'set-auto-launch' ? 'openAtLogin' : kind === 'set-minimize-to-tray' ? 'minimizeToTray' : 'relayOnly';
    if (result.settings![key] !== enabled) throw new Error('desktop-save-not-confirmed');
    return true;
  }

  async close(explicit: boolean): Promise<'hidden' | 'closed'> {
    const result = await this.request({ kind: explicit ? 'quit' : 'close' }, explicit ? ['closed'] : ['hidden', 'closed']);
    return result.kind as 'hidden' | 'closed';
  }

  async openExternal(url: string): Promise<boolean> {
    if (typeof url !== 'string' || !url || url.length > 2048) return false;
    const result = await this.request({ kind: 'open-external', url }, ['external-opened']);
    return result.opened!;
  }

  async beforeQuitReady(request: number): Promise<void> {
    if (!Number.isInteger(request) || request < 1 || request > 0xffffffff) throw new Error('desktop-request-invalid');
    await this.request({ kind: 'before-quit-ready', request }, ['before-quit-ready']);
  }

  async rendererReady(): Promise<void> { await this.request({ kind: 'renderer-ready' }, ['renderer-ready']); }
  async beforeQuitFailed(request: number): Promise<void> {
    if (!Number.isInteger(request) || request < 1 || request > 0xffffffff) throw new Error('desktop-request-invalid');
    await this.request({ kind: 'before-quit-failed', request }, ['before-quit-failed']);
  }

  dispose(): void { this.disposed = true; this.pendingSnapshot = null; }
}

export async function installPlatform(info: PlatformInfo, listenAccount?: (changed: () => void) => () => void,
  privacy?: { getRelayOnly: () => Promise<boolean>; setRelayOnly: (enabled: boolean) => Promise<boolean> }): Promise<() => void> {
  const descriptor = (value: unknown): value is NonNullable<PlatformInfo['desktop']> => desktopRecord(value, ['protocol', 'generation']) && value.protocol === 1
    && (value.generation === null || Number.isInteger(value.generation) && (value.generation as number) >= 1 && (value.generation as number) <= 0xffffffff);
  if (info.desktop && !descriptor(info.desktop)) throw new Error('desktop-contract-invalid');
  const desktopEnabled = !!info.desktop;
  const dynamicDesktop = desktopEnabled && info.mode === 'hybrid-native';
  const standardUpdater = info.mode === 'hybrid-native';
  const updater = standardUpdater ? new HybridUpdateClient(invoke, 'standard_update_action') : null;
  let desktop = info.desktop?.generation != null ? new DesktopClient(info.desktop.generation, invoke) : null;
  desktopHidden = false;
  nativeHidden = false;
  setMinimized(info.minimized);
  const maximizeListeners = new Set<(value: boolean) => void>();
  const beforeQuitListeners = new Set<() => void>();
  const desktopUnlisteners: Array<() => void> = [];
  let disposed = false;
  const updateAvailable = new Set<(info: UpdateInfo) => void>();
  const updateProgress = new Set<(progress: UpdateProgress) => void>();
  const updateDownloaded = new Set<(data: { filePath: string }) => void>();
  const updateErrors = new Set<(error: string) => void>();
  const updateInstalling = new Set<() => void>();
  let previousUpdate: UpdateSnapshot | null = null;
  let unlistenUpdates: () => void = () => undefined;
  let revision = 0;
  let beforeQuitRequest = 0;
  let refreshing: Promise<void> | null = null;
  let refreshAgain = false;
  let retirementRetried = false;
  let bindingFailure: unknown = null;
  const refreshOnce = async () => {
    const current = ++revision;
    try {
      const state = await invoke<PlatformInfo>('probe_info');
      if (disposed || current !== revision) return;
      if (dynamicDesktop) {
        if (state.mode !== info.mode || !descriptor(state.desktop)) throw new Error('desktop-contract-invalid');
        if (info.desktop!.generation !== state.desktop.generation) {
          desktop?.dispose();
          desktop = null;
          info.desktop = { ...state.desktop };
          beforeQuitRequest = 0;
          desktopHidden = false;
          for (const listener of visibilityListeners) listener();
        }
        const bound = await invoke<unknown>('desktop_state');
        if (disposed || current !== revision) return;
        if (!descriptor(bound) || bound.generation !== state.desktop.generation) throw new Error('desktop-owner-retired');
        if (!desktop && bound.generation !== null) {
          desktop = new DesktopClient(bound.generation, invoke);
          if (beforeQuitListeners.size) await desktop.rendererReady();
        }
        if (disposed || current !== revision) return;
        bindingFailure = null;
      }
      info.maximized = state.maximized;
      setMinimized(state.minimized);
      for (const callback of maximizeListeners) callback(info.maximized);
    } catch (error) {
      if (disposed || current !== revision) return;
      if (dynamicDesktop) {
        bindingFailure = error;
        desktop?.dispose();
        desktop = null;
        const code = typeof error === 'string' ? error : (error as { code?: string; message?: string })?.code ?? (error as Error)?.message;
        if (code === 'desktop-owner-retired' && !retirementRetried) {
          retirementRetried = true;
          refreshAgain = true;
          return;
        }
        reportDesktopError(error);
      } else { reportPrototypeError(error); }
    }
  };
  const refresh = (): Promise<void> => {
    if (disposed) return Promise.resolve();
    if (refreshing) { refreshAgain = true; return refreshing; }
    retirementRetried = false;
    const pending = (async () => { do { refreshAgain = false; await refreshOnce(); } while (refreshAgain && !disposed); })();
    refreshing = pending;
    const clear = () => { if (refreshing === pending) refreshing = null; };
    void pending.then(clear, clear);
    return pending;
  };
  const currentDesktop = async (): Promise<DesktopClient> => {
    if (dynamicDesktop) await refresh();
    if (bindingFailure) throw bindingFailure;
    if (disposed || !desktop) throw new Error('desktop-owner-retired');
    return desktop;
  };
  const relay = async (enabled?: boolean): Promise<boolean> => {
    if (disposed) throw new Error('desktop-owner-retired');
    if (!privacy) throw new Error('account-privacy-unavailable');
    const result = enabled === undefined ? await privacy.getRelayOnly() : await privacy.setRelayOnly(enabled);
    if (disposed) throw new Error('desktop-owner-retired');
    if (typeof result !== 'boolean' || enabled !== undefined && result !== true) throw new Error('account-protocol-invalid');
    return result;
  };
  const listenTasks: Array<{ assign: (unsubscribe: () => void) => void; task: Promise<() => void> }> = [];
  let unlisten: () => void = () => undefined;
  let unlistenHidden: () => void = () => undefined;
  if (updater) {
    listenTasks.push({
      assign: unsubscribe => { unlistenUpdates = unsubscribe; },
      task: window.__TAURI__.event.listen<UpdateSnapshot>('hybrid-standard-update-state', event => {
        if (disposed) return;
        const state = event.payload;
        if (!state || !['idle', 'available', 'downloading', 'downloaded', 'installing', 'error'].includes(state.status)) return;
        if (state.status === 'available' && state.updateInfo && (previousUpdate?.status !== 'available' || previousUpdate.updateInfo?.version !== state.updateInfo.version)) {
          for (const listener of updateAvailable) listener(state.updateInfo);
        }
        if (state.status === 'downloading' && state.progress) for (const listener of updateProgress) listener(state.progress);
        if (state.status === 'downloaded' && previousUpdate?.status !== 'downloaded') for (const listener of updateDownloaded) listener({ filePath: 'hybrid-native:staged-installer' });
        if (state.status === 'installing' && previousUpdate?.status !== 'installing') for (const listener of updateInstalling) listener();
        if (state.status === 'error' && state.error && (previousUpdate?.status !== 'error' || previousUpdate.error !== state.error)) {
          for (const listener of updateErrors) listener(state.error);
        }
        previousUpdate = state;
      })
    });
  }
  listenTasks.push({
    assign: unsubscribe => { unlisten = unsubscribe; },
    task: window.__TAURI__.event.listen<boolean>('probe-window-minimized', event => {
      if (!disposed && typeof event.payload === 'boolean') { revision++; setMinimized(event.payload); }
    })
  });
  listenTasks.push({
    assign: unsubscribe => { unlistenHidden = unsubscribe; },
    task: window.__TAURI__.event.listen<boolean>('probe-window-hidden', event => {
      if (disposed || typeof event.payload !== 'boolean' || nativeHidden === event.payload) return;
      nativeHidden = event.payload;
      for (const listener of visibilityListeners) listener();
    })
  });
  if (desktopEnabled) {
    listenTasks.push({
      assign: unsubscribe => { desktopUnlisteners.push(unsubscribe); },
      task: window.__TAURI__.event.listen<unknown>('hybrid-desktop-visibility', event => {
        if (disposed || !desktop || !desktopRecord(event.payload, ['generation', 'hidden'])
          || event.payload.generation !== info.desktop!.generation || typeof event.payload.hidden !== 'boolean') return;
        desktopHidden = event.payload.hidden;
        for (const listener of visibilityListeners) listener();
      })
    });
    listenTasks.push({
      assign: unsubscribe => { desktopUnlisteners.push(unsubscribe); },
      task: window.__TAURI__.event.listen<unknown>('hybrid-desktop-before-quit', event => {
        const payload = event.payload;
        if (disposed || !desktopRecord(payload, ['generation', 'request']) || payload.generation !== info.desktop!.generation
          || !Number.isInteger(payload.request) || (payload.request as number) <= beforeQuitRequest
          || (payload.request as number) > 0xffffffff) return;
        beforeQuitRequest = payload.request as number;
        const original = desktop;
        if (!original) return;
        void (async () => {
          for (const callback of beforeQuitListeners) {
            if (disposed || original !== desktop || payload.generation !== info.desktop!.generation) return;
            await callback();
          }
          if (!disposed && original === desktop && payload.generation === info.desktop!.generation) await original.beforeQuitReady(payload.request as number);
        })().catch(async error => {
          if (disposed || original !== desktop || payload.generation !== info.desktop!.generation) return;
          await original.beforeQuitFailed(payload.request as number).catch(() => undefined);
          if (!disposed && original === desktop) reportDesktopError(error);
        });
      })
    });
  }
  const listenResults = await Promise.allSettled(listenTasks.map(entry => entry.task));
  let listenError: unknown;
  for (let index = 0; index < listenResults.length; index++) {
    const result = listenResults[index];
    if (result.status === 'fulfilled') listenTasks[index].assign(result.value);
    else if (listenError === undefined) listenError = result.reason;
  }
  if (listenError !== undefined) {
    disposed = true;
    for (const unsubscribe of desktopUnlisteners) unsubscribe();
    unlisten();
    unlistenHidden();
    desktop?.dispose();
    updater?.dispose();
    unlistenUpdates();
    throw listenError;
  }
  await refresh();
  const action = (value: string) => {
    void invoke<boolean>('window_action', { action: value }).then(refresh).catch(reportPrototypeError);
  };
  const close = async (explicit: boolean): Promise<void> => {
    if (disposed) throw new Error('desktop-owner-retired');
    if (dynamicDesktop) {
      const result = await invoke<unknown>('desktop_window_close', { explicit });
      if (disposed) return;
      if (!desktopRecord(result, ['kind']) || !(explicit ? ['closed'] : ['closed', 'hidden']).includes(result.kind as string)) throw new Error('desktop-receipt-invalid');
    } else if (desktop) { await desktop.close(explicit); }
    else { action('close'); }
  };
  const controls = prototypeFacade<DesktopControls>({
    minimize: () => action('minimize'),
    maximize: () => action('toggle-maximize'),
    close: () => { void close(false).catch(error => { if (!disposed) reportDesktopError(error); }); },
    quit: () => { void close(true).catch(error => { if (!disposed) reportDesktopError(error); }); },
    ...(desktopEnabled ? {
      getAutoLaunch: () => currentDesktop().then(client => client.snapshot()).then(settings => settings.openAtLogin),
      setAutoLaunch: (enabled: boolean) => currentDesktop().then(client => client.set('set-auto-launch', enabled)),
      getMinimizeToTray: () => currentDesktop().then(client => client.snapshot()).then(settings => settings.minimizeToTray),
      setMinimizeToTray: (enabled: boolean) => currentDesktop().then(client => client.set('set-minimize-to-tray', enabled))
    } : {}),
    ...(dynamicDesktop ? {
      openExternalUrl: async (url: string) => {
        try {
          if (disposed || typeof url !== 'string' || !url || url.length > 2048) return false;
          const generation = info.desktop!.generation;
          const original = await currentDesktop();
          if (disposed || info.desktop!.generation !== generation) return false;
          return await original.openExternal(url);
        } catch { return false; }
      }
    } : {}),
    getAppVersion: async () => info.version,
    ...(updater ? {
      checkForUpdates: () => updater.check(),
      getUpdateStatus: () => updater.snapshot(),
      startUpdateDownload: async (url: string, version: string) => {
        const downloaded = await updater.download(url, version);
        if (!standardUpdater || !downloaded.success || disposed) return downloaded;
        return updater.install();
      },
      cancelUpdateDownload: () => updater.cancel(),
      installUpdate: () => updater.install()
    } : {}),
    onMaximizeChange: callback => {
      maximizeListeners.add(callback);
      callback(info.maximized);
      return () => { maximizeListeners.delete(callback); };
    },
    onBeforeQuit: desktopEnabled ? callback => {
      beforeQuitListeners.add(callback);
      if (desktop) {
        const original = desktop;
        void original.rendererReady().catch(error => { if (!disposed && original === desktop) reportDesktopError(error); });
      }
      return () => { beforeQuitListeners.delete(callback); };
    } : inactiveSubscription,
    onUpdateAvailable: updater ? callback => { updateAvailable.add(callback); return () => { updateAvailable.delete(callback); }; } : inactiveSubscription,
    onUpdateDownloadProgress: updater ? callback => { updateProgress.add(callback); return () => { updateProgress.delete(callback); }; } : inactiveSubscription,
    onUpdateDownloaded: updater ? callback => { updateDownloaded.add(callback); return () => { updateDownloaded.delete(callback); }; } : inactiveSubscription,
    onUpdateError: updater ? callback => { updateErrors.add(callback); return () => { updateErrors.delete(callback); }; } : inactiveSubscription,
    onUpdateInstalling: updater ? callback => { updateInstalling.add(callback); return () => { updateInstalling.delete(callback); }; } : inactiveSubscription
  });
  desktopControls = controls;
  window.windowControls = prototypeFacade<Window['windowControls']>({
    ...controls,
    ...(desktopEnabled ? {
      getWebrtcRelayOnly: () => dynamicDesktop ? relay() : currentDesktop().then(client => client.snapshot()).then(settings => settings.relayOnly),
      setWebrtcRelayOnly: (enabled: boolean) => dynamicDesktop ? (typeof enabled === 'boolean' ? relay(enabled) : Promise.reject(new Error('desktop-request-invalid'))) : currentDesktop().then(client => client.set('set-relay-only', enabled))
    } : {}),
    ...(updater ? { openUpdaterWindow: async () => false } : {}),
    remoteControlUnclipCursor: async () => false,
    onUpdateProgress: controls.onUpdateDownloadProgress,
    onRemoteControlHostActivity: inactiveSubscription,
    onRemoteControlPanicRevoke: inactiveSubscription
  });
  const onPointer = (event: PointerEvent) => {
    if (event.button !== 0 || !(event.target instanceof Element)) return;
    if (!event.target.closest('.title-bar') || event.target.closest('.title-no-drag')) return;
    action('drag');
  };
  const onDoubleClick = (event: MouseEvent) => {
    if (!(event.target instanceof Element)) return;
    if (event.target.closest('.title-bar') && !event.target.closest('.title-no-drag')) action('toggle-maximize');
  };
  document.addEventListener('pointerdown', onPointer);
  document.addEventListener('dblclick', onDoubleClick);
  const onVisibility = () => { for (const listener of visibilityListeners) listener(); };
  document.addEventListener('visibilitychange', onVisibility);
  window.addEventListener('resize', refresh);
  const unlistenAccount = dynamicDesktop && listenAccount ? listenAccount(() => { void refresh(); }) : () => undefined;
  return () => {
    disposed = true;
    revision++;
    maximizeListeners.clear();
    beforeQuitListeners.clear();
    unlistenAccount();
    desktop?.dispose();
    updater?.dispose();
    unlistenUpdates();
    updateAvailable.clear();
    updateProgress.clear();
    updateDownloaded.clear();
    updateErrors.clear();
    updateInstalling.clear();
    for (const unsubscribe of desktopUnlisteners) unsubscribe();
    unlisten();
    unlistenHidden();
    document.removeEventListener('pointerdown', onPointer);
    document.removeEventListener('dblclick', onDoubleClick);
    document.removeEventListener('visibilitychange', onVisibility);
    window.removeEventListener('resize', refresh);
  };
}
