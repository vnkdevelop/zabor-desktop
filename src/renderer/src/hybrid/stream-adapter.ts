import type { StreamSession } from './stream-session';
import { streamError } from './stream-contract.ts';
import { StreamPickerClient } from './stream-picker.ts';

let installed: StreamSession | null = null;
let picker: StreamPickerClient | null = null;
let resyncConnection: (() => Promise<void>) | null = null;
const listeners = new Set<() => void>();

export function registerStreamConnectionResync(handler: (() => Promise<void>) | null): () => void {
  resyncConnection = handler;
  return () => { if (resyncConnection === handler) resyncConnection = null; };
}

export function resyncNativeStreamConnection(): Promise<void> {
  return resyncConnection ? resyncConnection() : Promise.resolve();
}

function notify(): void { for (const listener of listeners) listener(); }

export function installStreamAdapter(session: StreamSession): () => Promise<void> {
  if (installed || !session.state()) throw streamError('native-stream-adapter-unavailable');
  installed = session;
  picker = new StreamPickerClient(session);
  const releaseState = session.subscribeState(notify);
  session.restoreVolumes?.();
  notify();
  let cleanup: Promise<void> | null = null;
  return () => {
    if (cleanup) return cleanup;
    cleanup = session.stop().then(() => {
      releaseState();
      if (installed === session) { installed = null; picker = null; }
      notify();
    });
    return cleanup;
  };
}

export function currentStreamSession(): StreamSession | null { return installed; }
export function hasNativeStream(peer: string): boolean { return installed?.has(peer) ?? false; }
export function clearNativeLocalStream(): void { installed?.clearLocalSource(); }
export function subscribeStreamAdapter(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function refreshNativeStreamInterest(): void { installed?.refreshInterest(); }

export function setNativeStreamVolume(peer: string, volume: number): Promise<void> {
  if (!installed?.has(peer) || peer === installed.state()?.context.owner) return Promise.resolve();
  return installed.setVolume(peer, volume);
}

export async function startNativeCapture(source: string, quality: 'high' | 'medium' | 'low' | 'camera', includeAudio: boolean, allowRemoteControl = false): Promise<boolean> {
  if (!installed) throw streamError('native-stream-capture-hook-required');
  return installed.startCapture(source, quality, includeAudio, allowRemoteControl);
}

export function stopNativeCapture(): Promise<void> {
  if (!installed) throw streamError('native-stream-capture-hook-required');
  return installed.stopCapture();
}

export function confirmNativeCapture(quality: string): Promise<boolean> {
  if (!installed) return Promise.reject(streamError('native-stream-capture-hook-required'));
  return installed.confirmCapture(quality);
}

export function resyncNativeStreams(): Promise<boolean> {
  if (!installed) return Promise.reject(streamError('native-stream-adapter-unavailable'));
  return installed.refreshSnapshot();
}

export function nativePickerClient(): StreamPickerClient {
  if (!picker) throw streamError('native-stream-adapter-unavailable');
  return picker;
}

export async function getNativePickerSources(kind: 'screen' | 'window' | 'camera') {
  const snapshot = await nativePickerClient().list(kind);
  return snapshot.sources.map(source => ({ id: source.id, name: source.name, thumbnail: '', appIcon: null }));
}

export function pauseNativePicker(): Promise<void> { return nativePickerClient().pause(); }
