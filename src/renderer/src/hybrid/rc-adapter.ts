import { invoke } from './platform';
import { useAppStore } from '../store/useAppStore';
import { isShortcutSafe, RC_OP_START, RC_OP_STOP, RC_OP_RESET } from '../services/remoteControl';
import { RcClient } from './rc-client';
import type { RcProjection } from './rc-contract';

let client: RcClient | null = null;
let releaseTask: Promise<void> | null = null;

function failure(error: unknown): void {
  useAppStore.getState().setRemoteControlState({ isControlling: false, isRevoked: true, isCursorHidden: false });
  window.dispatchEvent(new CustomEvent('hybrid-rc-error', { detail: error }));
}

export function bindNativeRemoteControl(initial: RcProjection, current: (context: RcProjection['context']) => boolean): void {
  if (client) throw new Error('native-rc-owner-already-bound');
  client = new RcClient({ invoke, current, failure, project: value => {
    useAppStore.getState().setRemoteControlState({ isControlling: value.phase === 'ready', isHostActive: value.hostActive,
      isRevoked: value.phase === 'failed', isCursorHidden: value.confined });
  } }, initial);
  releaseTask = null;
}

export function acceptNativeRemoteControl(value: unknown): boolean { return client?.accept(value) ?? false; }

export function nativeRemoteControlState(): RcProjection | null { return client?.state() ?? null; }
export function refreshNativeRemoteControl(): Promise<void> { return client ? client.refresh() : Promise.resolve(); }

function owner(): RcClient { if (!client) throw new Error('native-rc-owner-required'); return client; }

export const nativeRemoteControl = {
  ensureRemoteControlChannelForStreamer: (peer: string): null => { owner().validateReference(peer); return null; },
  switchViewerToP2PForRemoteControl: async (peer: string): Promise<void> => { owner().validateReference(peer); },
  sendViewerMove: (peer: string, x: number, y: number): void => owner().input(peer, { kind: 'move', x, y }),
  sendViewerMouseButton: (peer: string, button: number, down: boolean): void => owner().input(peer, { kind: 'mouse', button, down }),
  sendViewerMouseWheel: (peer: string, vertical: number, horizontal = 0): void => owner().input(peer, { kind: 'wheel', vertical, horizontal }),
  sendViewerKey: (peer: string, vk: number, down: boolean, modifiers = 0): void => {
    if (down && !isShortcutSafe(vk, { shift: !!(modifiers & 1), ctrl: !!(modifiers & 2), alt: !!(modifiers & 4), win: !!(modifiers & 8) })) return;
    owner().input(peer, { kind: 'key', vk, down, modifiers });
  },
  sendViewerSignal: (peer: string, opcode: number): void => {
    const kind = opcode === RC_OP_START ? 'start' : opcode === RC_OP_STOP ? 'stop' : opcode === RC_OP_RESET ? 'reset' : null;
    if (!kind) throw new Error('native-rc-signal-owned-by-original-worker');
    owner().operation(peer, { kind });
  },
  setViewerConfinement: (peer: string, confined: boolean): void => owner().operation(peer, { kind: 'confine', confined }),
  revokeControlTarget: (peer: string): void => owner().operation(peer, { kind: 'revoke-host' }),
  viewerSurface: (peer: string, bounds: [number, number, number, number], blocked: boolean): Promise<void> => owner().hints(peer, bounds, blocked),
};

export function releaseNativeRemoteControl(): Promise<void> {
  if (releaseTask) return releaseTask;
  const previous = client;
  releaseTask = (previous ? previous.stop() : Promise.resolve()).then(() => {
    if (client !== previous) return;
    client = null;
    useAppStore.getState().setRemoteControlState({ isControlling: false, isHostActive: false, isCursorHidden: false });
  });
  return releaseTask;
}
