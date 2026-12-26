import type { AudioSettingsPayload } from '../services/signalr';
import { decodeAudioSettings } from './account-client';
import { PrototypeOperationError } from './prototype';

const defaults = (): AudioSettingsPayload => ({
  inputVolume: 100, outputVolume: 100, selectedInput: 'default', selectedOutput: 'default',
  noiseSuppression: true, userVolumes: {}, language: 'ru', micThresholdMode: 'auto',
  manualThresholdValue: -42, smartNoiseModel: 'rnnoise', speechAnalyzer: true,
  echoCancellation: false, suppressionStrength: 15, ultraLowLatency: false
});

let enabled = false;
let preferences = defaults();

export function enableAudioPreferences(value: boolean): void {
  enabled = value;
  preferences = defaults();
}

export function resetAudioPreferences(): void { preferences = defaults(); }

export function audioPreference<K extends keyof AudioSettingsPayload>(key: K, fallback: AudioSettingsPayload[K]): AudioSettingsPayload[K] {
  return enabled ? preferences[key] : fallback;
}

export function presentAudioSettings(settings: AudioSettingsPayload): AudioSettingsPayload {
  if (!enabled) throw new PrototypeOperationError();
  preferences = { ...defaults(), ...decodeAudioSettings(settings) };
  return decodeAudioSettings(preferences);
}

export function editAudioPreference<K extends keyof AudioSettingsPayload>(key: K, value: AudioSettingsPayload[K]): void {
  if (!enabled) throw new PrototypeOperationError();
  preferences = decodeAudioSettings({ ...preferences, [key]: value });
}
