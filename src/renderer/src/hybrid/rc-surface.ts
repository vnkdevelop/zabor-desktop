import { useEffect } from 'react';
import type { RefObject } from 'react';
import { useAppStore } from '../store/useAppStore';
import { getWinVkCode, RC_OP_START } from '../services/remoteControl';
import i18n from '../i18n';
import { currentStreamSession } from './stream-adapter';
import { sameStreamContext, sameStreamSource } from './stream-contract';
import { invoke, isWindowHidden, subscribeWindowVisibility } from './platform';
import { isPrivateNativePresentation } from './prototype';
import { nativeRemoteControl, nativeRemoteControlState, refreshNativeRemoteControl, releaseNativeRemoteControl } from './rc-adapter';
import { resyncNativeRcRuntime } from './rc-runtime';
import { readRcCleanup, readRcReference, sameRcContext, type RcContext } from './rc-contract';

const surfaceToggles = new Map<string, () => Promise<void>>();
let selectionPending = false;
let retirement: Promise<void> | null = null;

function retireNativeContext(context: RcContext): Promise<void> {
  if (retirement) return retirement;
  retirement = (async () => {
    const bound = nativeRemoteControlState();
    if (bound && sameRcContext(bound.context, context)) await releaseNativeRemoteControl();
    else readRcCleanup(await invoke('rc_close_view', { context }), context);
  })().then(() => { retirement = null; });
  return retirement;
}

export function toggleNativeRemoteControl(peer: string): Promise<void> {
  const toggle = surfaceToggles.get(peer);
  return toggle ? toggle() : Promise.reject(new Error('native-rc-surface-unavailable'));
}

function viewport(canvas: HTMLCanvasElement): [number, number, number, number] | null {
  const bounds = canvas.getBoundingClientRect();
  if (bounds.width <= 0 || bounds.height <= 0 || canvas.width <= 1 || canvas.height <= 1) return null;
  const scale = Math.min(bounds.width / canvas.width, bounds.height / canvas.height);
  const width = canvas.width * scale;
  const height = canvas.height * scale;
  return [bounds.left + (bounds.width - width) / 2, bounds.top + (bounds.height - height) / 2, width, height];
}

export function useNativeRemoteControlSurface(root: RefObject<HTMLDivElement | null>, peer: string, fullscreen: boolean, local: boolean): void {
  useEffect(() => {
    if (!isPrivateNativePresentation() || !fullscreen || local) return;
    let alive = true;
    let intent = 0;
    let toggleHeld = false;
    let hints: Promise<void> | null = null;
    let sentLayout: { context: RcContext; bounds: NonNullable<ReturnType<typeof viewport>> } | null = null;
    const selected = () => {
      const state = nativeRemoteControlState();
      return state?.target?.peer === peer ? state : null;
    };
    const active = () => {
      const store = useAppStore.getState();
      return alive && document.hasFocus() && !isWindowHidden() && store.activeStreamId === peer
        && store.isStreamFullscreen && !Object.values(store.modals).some(Boolean);
    };
    const failure = () => {
      const message = i18n.t('validation.connectionError');
      useAppStore.getState().setSystemToast(message);
      if (typeof setTimeout === 'function') {
        setTimeout(() => {
          const current = useAppStore.getState();
          if (current.systemToast === message) current.setSystemToast(null);
        }, 4000);
      }
    };
    const stop = () => {
      intent++;
      if (selectionPending || retirement) return;
      const state = selected();
      if (state) void retireNativeContext(state.context).catch(failure);
    };
    const layout = () => {
      const surface = root.current?.querySelector<HTMLCanvasElement>('[data-native-stream-mode="live"]');
      return surface ? viewport(surface) : null;
    };
    const maintain = () => {
      if (!active()) { stop(); return; }
      if (retirement || selectionPending) return;
      const state = selected();
      if (!state) return;
      const bounds = layout();
      if (!bounds || state.phase === 'releasing' || state.phase === 'released' || state.phase === 'failed') { stop(); return; }
      if (hints || (sentLayout && sameRcContext(sentLayout.context, state.context)
        && bounds.every((value, index) => value === sentLayout?.bounds[index]))) return;
      sentLayout = { context: state.context, bounds };
      hints = (async () => nativeRemoteControl.viewerSurface(peer, bounds, false))().catch(() => {
        const current = selected();
        if (alive && current && sameRcContext(state.context, current.context)) stop();
      }).finally(() => { hints = null; });
    };
    const start = async () => {
      if (selectionPending || !active()) return;
      selectionPending = true;
      const started = intent;
      const currentIntent = () => started === intent && active();
      let unstarted: RcContext | null = null;
      try {
        if (retirement && !await retirement.then(() => true, () => false)) return;
        if (!currentIntent()) return;
        await resyncNativeRcRuntime();
        if (!currentIntent()) return;
        const previous = selected();
        if (previous) { await retireNativeContext(previous.context); return; }
        const state = nativeRemoteControlState();
        const streams = currentStreamSession()?.state();
        const source = streams?.sources.find(source => source.peer === peer && source.sourceEpoch === null);
        const bounds = layout();
        if (!currentIntent() || !state || state.phase !== 'inactive' || state.target || state.host || !streams || !source || !bounds) return;
        const result = await invoke('rc_select', { context: state.context,
          request: { context: streams.context, slot: source.slot, sourceGeneration: source.sourceGeneration }, bounds });
        unstarted = state.context;
        if (!currentIntent()) return;
        const reference = readRcReference(result);
        if (reference.peer !== peer) throw new Error('stale-native-rc-reference');
        await refreshNativeRemoteControl();
        const current = nativeRemoteControlState();
        const latestStreams = currentStreamSession()?.state();
        if (!currentIntent() || !layout() || !current || current.phase !== 'inactive' || !sameRcContext(state.context, current.context)
          || current.target?.handle !== reference.handle || current.target.sourceHandle !== reference.sourceHandle
          || !latestStreams || !sameStreamContext(streams.context, latestStreams.context)
          || !latestStreams.sources.some(value => sameStreamSource(value, source))) return;
        nativeRemoteControl.sendViewerSignal(peer, RC_OP_START);
        unstarted = null;
      } finally {
        try { if (unstarted) await retireNativeContext(unstarted); }
        finally { selectionPending = false; }
      }
    };
    surfaceToggles.set(peer, start);
    const key = (event: KeyboardEvent, down: boolean) => {
      if (down && event.ctrlKey && event.altKey && event.code === 'KeyK') {
        event.preventDefault(); event.stopImmediatePropagation();
        if (!event.repeat) void start().catch(failure);
        return;
      }
      const state = selected();
      if (retirement || selectionPending || state?.phase !== 'ready') return;
      if (!active() || !layout()) { stop(); return; }
      if (event.code === 'Escape' && down && event.ctrlKey) {
        event.preventDefault(); event.stopImmediatePropagation();
        toggleHeld = true;
        if (!event.repeat) nativeRemoteControl.setViewerConfinement(peer, !state.confined);
        return;
      }
      if (event.code === 'Escape' && !down && toggleHeld) {
        toggleHeld = false;
        event.preventDefault(); event.stopImmediatePropagation();
        return;
      }
      if (event.code === 'KeyK' && event.ctrlKey && event.altKey) return;
      event.preventDefault(); event.stopImmediatePropagation();
      const modifiers = Number(event.shiftKey) | Number(event.ctrlKey) << 1 | Number(event.altKey) << 2 | Number(event.metaKey) << 3;
      nativeRemoteControl.sendViewerKey(peer, getWinVkCode(event), down, modifiers);
    };
    const mouse = (event: MouseEvent, down?: boolean) => {
      if (retirement || selectionPending || selected()?.phase !== 'ready') return;
      if (!active()) { stop(); return; }
      const bounds = layout();
      if (!bounds) { stop(); return; }
      const x = (event.clientX - bounds[0]) / bounds[2];
      const y = (event.clientY - bounds[1]) / bounds[3];
      if (down === undefined || down) {
        if (x < 0 || x > 1 || y < 0 || y > 1) return;
        nativeRemoteControl.sendViewerMove(peer, x, y);
      }
      if (down !== undefined && event.button <= 2) nativeRemoteControl.sendViewerMouseButton(peer, event.button, down);
      event.preventDefault();
    };
    const keyDown = (event: KeyboardEvent) => { try { key(event, true); } catch { stop(); } };
    const keyUp = (event: KeyboardEvent) => { try { key(event, false); } catch { stop(); } };
    const move = (event: MouseEvent) => { try { mouse(event); } catch { stop(); } };
    const down = (event: MouseEvent) => { try { mouse(event, true); } catch { stop(); } };
    const up = (event: MouseEvent) => { try { mouse(event, false); } catch { stop(); } };
    const wheel = (event: WheelEvent) => {
      if (retirement || selectionPending || selected()?.phase !== 'ready') return;
      if (!active() || !layout()) { stop(); return; }
      event.preventDefault();
      try { nativeRemoteControl.sendViewerMouseWheel(peer, Math.max(-32768, Math.min(32767, Math.round(event.deltaY))), Math.max(-32768, Math.min(32767, Math.round(event.deltaX)))); } catch { stop(); }
    };
    window.addEventListener('keydown', keyDown, true);
    window.addEventListener('keyup', keyUp, true);
    window.addEventListener('mouseup', up);
    window.addEventListener('blur', stop);
    window.addEventListener('resize', maintain);
    const element = root.current;
    element?.addEventListener('mousemove', move);
    element?.addEventListener('mousedown', down);
    element?.addEventListener('wheel', wheel, { passive: false });
    const observer = new ResizeObserver(maintain);
    if (element) observer.observe(element);
    const unsubscribe = useAppStore.subscribe(maintain);
    const unsubscribeVisibility = subscribeWindowVisibility(maintain);
    return () => {
      if (surfaceToggles.get(peer) === start) surfaceToggles.delete(peer);
      alive = false; unsubscribe(); unsubscribeVisibility(); observer.disconnect(); stop();
      window.removeEventListener('keydown', keyDown, true);
      window.removeEventListener('keyup', keyUp, true);
      window.removeEventListener('mouseup', up);
      window.removeEventListener('blur', stop);
      window.removeEventListener('resize', maintain);
      element?.removeEventListener('mousemove', move);
      element?.removeEventListener('mousedown', down);
      element?.removeEventListener('wheel', wheel);
    };
  }, [root, peer, fullscreen, local]);
}
