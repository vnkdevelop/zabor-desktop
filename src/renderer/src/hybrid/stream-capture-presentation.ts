import { sameStreamContext, streamError, type StreamContext } from './stream-contract.ts';
import type { StreamSession } from './stream-session.ts';

export interface PickerCaptureSelection {
  source: string;
  quality: 'low' | 'medium' | 'high' | 'camera';
  includeAudio: boolean;
  allowRemoteControl: boolean;
}

export interface CapturePresentation {
  current: (owner: string) => boolean;
  started: (owner: string, quality: PickerCaptureSelection['quality'], allowRemoteControl: boolean) => void;
  stopped: (owner: string) => void;
  failed: (owner: string) => void;
}

export class StreamCaptureCleanupError extends Error {
  readonly errors: readonly unknown[];

  constructor(capture: unknown, cleanup: unknown) {
    super('native-stream-capture-cleanup-incomplete');
    this.name = 'StreamCaptureCleanupError';
    this.errors = Object.freeze([capture, cleanup]);
  }
}

function owned(session: StreamSession, context: StreamContext, presentation: CapturePresentation): boolean {
  const state = session.state();
  return !!state && sameStreamContext(state.context, context) && presentation.current(context.owner);
}

export async function presentPickerCapture(session: StreamSession | null, selection: PickerCaptureSelection, presentation: CapturePresentation): Promise<void> {
  const context = session?.state()?.context;
  if (!session || !context || !owned(session, context, presentation)) throw streamError('native-stream-adapter-unavailable');
  const request = session.startCapture(selection.source, selection.quality, selection.includeAudio, selection.allowRemoteControl);
  try {
    await request;
    if (!session.ownsCapture(request)) throw streamError('stale-native-stream-capture');
    await session.confirmCapture(selection.quality);
  } catch (error) {
    if (!session.ownsCapture(request)) throw error;
    try {
      if (session.state()) await session.stopCapture();
      else await session.stop();
    } catch (cleanup) {
      if (owned(session, context, presentation) && session.ownsCapture(request)) presentation.failed(context.owner);
      throw new StreamCaptureCleanupError(error, cleanup);
    }
    if (owned(session, context, presentation) && session.ownsCapture(request)) { presentation.stopped(context.owner); presentation.failed(context.owner); }
    throw error;
  }
  if (!owned(session, context, presentation) || !session.captureActive(request)) {
    if (!session.state()) await session.stop();
    throw streamError('stale-native-stream-context');
  }
  presentation.started(context.owner, selection.quality, selection.allowRemoteControl);
}

export async function presentCaptureStop(session: StreamSession | null, presentation: CapturePresentation): Promise<void> {
  const context = session?.state()?.context;
  if (!session || !context || !owned(session, context, presentation)) throw streamError('native-stream-adapter-unavailable');
  const request = session.stopCapture();
  await request;
  if (!owned(session, context, presentation) || !session.ownsCaptureStop(request)) {
    if (!session.state()) await session.stop();
    throw streamError('stale-native-stream-context');
  }
  presentation.stopped(context.owner);
}
