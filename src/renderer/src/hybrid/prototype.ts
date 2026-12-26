import i18n from '../i18n';
import { useAppStore } from '../store/useAppStore';
import type { PlatformInfo } from './platform';

const messages = {
  ru: {
    badge: 'прототип интерфейса · серверные функции ещё не подключены',
    accountBadge: 'локальный тест входа и настроек через Rust · звук, звонки и чат ещё не подключены',
    denied: 'эта функция ещё не подключена к Rust',
    user: 'пример профиля',
    friend: 'пример друга',
    channel: 'пример канала',
    video: 'проверка нативного видео',
    start: 'запустить 3 потока',
    stop: 'остановить',
    frames: 'кадров',
    error: 'ошибка проверки видео',
    videoNote: 'синтетические кадры через существующий Rust-декодер · не реальная трансляция',
    streamOwner: 'пример видео {{number}}',
    layoutNote: 'только пример раскладки',
    layout: { channel: 'канал', call: 'звонок', stopped: 'убрать видео' }
  },
  en: {
    badge: 'interface prototype · server features are not connected yet',
    accountBadge: 'local Rust sign-in and preferences fixture · audio, calls and chat are not connected yet',
    denied: 'this feature is not connected to Rust yet',
    user: 'sample profile',
    friend: 'sample friend',
    channel: 'sample channel',
    video: 'native video probe',
    start: 'start 3 streams',
    stop: 'stop',
    frames: 'frames',
    error: 'video probe failed',
    videoNote: 'synthetic frames through the existing Rust decoder · not a live stream',
    streamOwner: 'sample video {{number}}',
    layoutNote: 'layout fixture only',
    layout: { channel: 'channel', call: 'call', stopped: 'remove video' }
  }
};

for (const [locale, strings] of Object.entries(messages)) {
  i18n.addResourceBundle(locale, 'translation', { hybridPrototype: strings }, true, false);
}

export class PrototypeOperationError extends Error {
  constructor() {
    super('hybrid-prototype-operation-not-connected');
  }
}

export interface PrivateRuntimeInfo extends PlatformInfo {
  protocol: 1;
  mode: 'private-native' | 'hybrid-native';
  runtimeInfo: {
    kind: 'private-native' | 'hybrid-native';
    startup: 'native-session-resume';
    profileNamespace: 'zabor-desktop-hybrid-private' | 'zabor-desktop-hybrid';
    credentialStorage: 'native-only';
  };
}

export function privateRuntimeInfo(value: unknown): PrivateRuntimeInfo {
  const record = (input: unknown): input is Record<string, unknown> => !!input && typeof input === 'object' && !Array.isArray(input);
  if (!record(value) || value.protocol !== 1 || !['private-native', 'hybrid-native'].includes(value.mode as string)
    || typeof value.version !== 'string' || !value.version || value.version.length > 128 || /[\x00-\x1f\x7f]/.test(value.version)
    || typeof value.maximized !== 'boolean' || typeof value.minimized !== 'boolean'
    || Object.keys(value).some(key => !['protocol', 'mode', 'version', 'maximized', 'minimized', 'runtimeInfo', 'desktop'].includes(key))) throw new Error('private-native-runtime-contract-invalid');
  const runtime = value.runtimeInfo;
  if (!record(runtime) || Object.keys(runtime).length !== 4 || runtime.kind !== value.mode
    || runtime.startup !== 'native-session-resume' || runtime.profileNamespace !== (value.mode === 'hybrid-native' ? 'zabor-desktop-hybrid' : 'zabor-desktop-hybrid-private')
    || runtime.credentialStorage !== 'native-only') throw new Error('private-native-runtime-contract-invalid');
  if (value.desktop !== undefined && (!record(value.desktop) || Object.keys(value.desktop).length !== 2
    || value.desktop.protocol !== 1 || value.desktop.generation !== null && (!Number.isInteger(value.desktop.generation)
    || (value.desktop.generation as number) < 1 || (value.desktop.generation as number) > 0xffffffff))) throw new Error('private-native-desktop-contract-invalid');
  return value as unknown as PrivateRuntimeInfo;
}

let privateNative = false;

export function setPrivateNativePresentation(enabled: boolean): void { privateNative = enabled; }

export function isPrivateNativePresentation(): boolean { return privateNative; }

export class NativeOperationError extends PrototypeOperationError {
  constructor(public readonly operation: string) {
    super();
    this.message = 'private-native-operation-unavailable';
    this.name = 'NativeOperationError';
  }
}

export function denied(): never {
  throw privateNative ? new NativeOperationError('unavailable') : new PrototypeOperationError();
}

export async function deniedAsync(): Promise<never> {
  return denied();
}

export function inactiveSubscription(): () => void {
  return () => undefined;
}

export function prototypeFacade<T extends object>(presentation: Partial<T>): T {
  return new Proxy(presentation, {
    get(target, property) {
      if (Object.prototype.hasOwnProperty.call(target, property)) return Reflect.get(target, property);
      if (property === 'then' || typeof property === 'symbol') return undefined;
      return privateNative ? async () => { throw new NativeOperationError(String(property)); } : deniedAsync;
    }
  }) as T;
}

export function reportPrototypeError(error: unknown): void {
  if (!(error instanceof PrototypeOperationError)) return;
  useAppStore.getState().setSystemToast(i18n.t('hybridPrototype.denied'));
}

export function reportDesktopError(_error: unknown): void {
  useAppStore.getState().setSystemToast(i18n.t('common.error'));
}
