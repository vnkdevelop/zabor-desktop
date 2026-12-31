import type { webrtc as OriginalService } from '../services/webrtc';
import { deniedAsync, prototypeFacade, PrototypeOperationError, reportDesktopError } from './prototype';
import { audioPreference, editAudioPreference } from './audio-preferences';
import { useAppStore } from '../store/useAppStore';
import { audioClient, isAudioFixture } from './audio';
import type { AudioPreferenceKey } from './audio-client';
import { setNativeUserState, isNativeRelayOnly, setNativeRelayOnly } from './signalr';
import { refreshNativeStreamInterest, startNativeCapture, stopNativeCapture, resyncNativeStreams, setNativeStreamVolume } from './stream-adapter';

export type * from '../services/webrtc';
export const MIC_TEST_SILENCE_DBFS = -80;
export const MIN_SUPPRESSION_STRENGTH_DB = 5;
export const MAX_SUPPRESSION_STRENGTH_DB = 30;
export const VAD_CALIBRATION_ENABLED = false;

export class CalibrationError extends Error {
  constructor(public readonly code: import('../services/webrtc').CalibrationFailureCode, public readonly detail = '') {
    super(detail ? `${code}: ${detail}` : code);
    this.name = 'CalibrationError';
  }
}

function editPreference<K extends AudioPreferenceKey>(key: K, value: Parameters<typeof editAudioPreference<K>>[1]): void {
  const previous = audioPreference(key, value);
  editAudioPreference(key, value);
  const next = audioPreference(key, value);
  if (isAudioFixture() && !Object.is(previous, next)) audioClient().editPreference(key, next);
}

export const webrtc: Pick<typeof OriginalService, keyof typeof OriginalService> = prototypeFacade<Pick<typeof OriginalService, keyof typeof OriginalService>>({
  localVideoStream: null,
  setDeafened: deafened => {
    const owner = useAppStore.getState().currentUser;
    if (!owner) throw new PrototypeOperationError();
    setNativeUserState(owner.isMuted, deafened);
  },
  toggleMute: muted => {
    const owner = useAppStore.getState().currentUser;
    if (!owner) throw new PrototypeOperationError();
    setNativeUserState(muted, owner.isDeafened);
  },
  isUltraLowLatency: () => audioPreference('ultraLowLatency', false) ?? false,
  isNoiseSuppressionEnabled: () => audioPreference('noiseSuppression', true),
  getSmartNoiseModel: () => audioPreference('smartNoiseModel', 'rnnoise') ?? 'rnnoise',
  getSuppressionStrength: () => audioPreference('suppressionStrength', 15) ?? 15,
  isSpeechAnalyzerEnabled: () => audioPreference('speechAnalyzer', true) ?? true,
  isEchoCancellationEnabled: () => audioPreference('echoCancellation', false) ?? false,
  setInputVolume: value => editPreference('inputVolume', value),
  setOutputVolume: value => editPreference('outputVolume', value),
  setInputDevice: value => editPreference('selectedInput', value),
  setOutputDevice: value => editPreference('selectedOutput', value),
  setNoiseSuppression: value => editPreference('noiseSuppression', value),
  setUltraLowLatency: value => editPreference('ultraLowLatency', value),
  setSmartNoiseModel: value => editPreference('smartNoiseModel', value),
  setSuppressionStrength: value => editPreference('suppressionStrength', value),
  setSpeechAnalyzerEnabled: value => editPreference('speechAnalyzer', value),
  setEchoCancellationEnabled: value => editPreference('echoCancellation', value),
  setMicThresholdParams: (mode, value) => {
    editPreference('micThresholdMode', mode);
    editPreference('manualThresholdValue', value);
  },
  setNoiseSuppressionMode: async mode => editPreference('micThresholdMode', mode),
  updateSettings: async (input, suppression) => {
    editPreference('selectedInput', input);
    editPreference('noiseSuppression', suppression);
  },
  setUserVolume: (id, value) => {
    const current = audioPreference('userVolumes', {}) ?? {};
    const previous = current[id];
    editAudioPreference('userVolumes', { ...current, [id]: value });
    useAppStore.getState().setUserVolume(id, value);
    const next = (audioPreference('userVolumes', {}) ?? {})[id];
    if (isAudioFixture() && !Object.is(previous, next)) audioClient().setPeerVolume(id, value);
  },
  setUserVolumeRealtime: (id, value) => { if (isAudioFixture()) audioClient().setPeerVolume(id, value); },
  setStreamVolumeRealtime: (id, value) => {
    const normalized = Math.round(Math.max(0, Math.min(200, Number.isFinite(value) ? value : 100)));
    void setNativeStreamVolume(id, normalized).catch(error => {
      const code = (error as { code?: unknown } | null)?.code;
      if (code === 'stale-native-stream-source' || code === 'stale-native-stream-context') return;
      reportDesktopError(error);
    });
  },
  updateRemoteStreamVolume: id => {
    const raw = useAppStore.getState().streamVolumes[id] ?? 100;
    const normalized = Math.round(Math.max(0, Math.min(200, Number.isFinite(raw) ? raw : 100)));
    void setNativeStreamVolume(id, normalized).catch(error => {
      const code = (error as { code?: unknown } | null)?.code;
      if (code === 'stale-native-stream-source' || code === 'stale-native-stream-context') return;
      reportDesktopError(error);
    });
    refreshNativeStreamInterest();
  },
  isRelayOnlyIce: isNativeRelayOnly,
  setRelayOnlyIce: enabled => { void setNativeRelayOnly(enabled).catch(reportDesktopError); },
  isCalibrationAvailable: () => false,
  calibrateMic: async () => { throw new CalibrationError('CALIBRATION_ENGINE_UNAVAILABLE', 'Voice calibration is disabled, the VAD threshold is fixed'); },
  isMicTestRecording: () => isAudioFixture() && audioClient().isMicTestRecording(),
  isMicTestPlaying: () => isAudioFixture() && audioClient().isMicTestPlaying(),
  getMicTestDuration: () => isAudioFixture() ? audioClient().getMicTestDuration() : 0,
  getMicTestPosition: () => isAudioFixture() ? audioClient().getMicTestPosition() : 0,
  prepareMicTest: () => isAudioFixture() ? audioClient().prepareMicTest().catch(error => {
    if ((error as Error)?.message !== 'MIC_TEST_CANCELLED') throw error;
  }) : deniedAsync(),
  recordMicTest: (onArmed, durationMs) => audioClient().recordMicTest(onArmed, durationMs),
  playMicTest: offset => isAudioFixture() && audioClient().playMicTest(offset),
  seekMicTest: seconds => { if (isAudioFixture()) audioClient().seekMicTest(seconds); },
  subscribeMicLevel: callback => isAudioFixture() ? audioClient().subscribeMicLevel(callback) : () => undefined,
  onMicTestEnded: callback => { if (isAudioFixture()) audioClient().onMicTestEnded(callback); },
  pauseMicTest: () => { if (isAudioFixture()) audioClient().pauseMicTest(); },
  disposeMicTest: () => { if (isAudioFixture()) audioClient().disposeMicTest(); },
  releaseMicTestPreparation: () => { if (isAudioFixture()) audioClient().releaseMicTestPreparation(); },
  startScreenShare: (source, quality, includeAudio, allowRemoteControl) => startNativeCapture(source, quality, includeAudio, allowRemoteControl),
  stopScreenShare: () => { void stopNativeCapture().catch(error => window.dispatchEvent(new CustomEvent('hybrid-stream-error', { detail: error }))); },
  syncRemoteVideoStream: () => { void resyncNativeStreams().catch(error => window.dispatchEvent(new CustomEvent('hybrid-stream-error', { detail: error }))); },
  scheduleStreamViewInterestReport: () => refreshNativeStreamInterest()
});

export const webrtcService: Pick<typeof OriginalService, keyof typeof OriginalService> = webrtc;
