import { useMemo, useSyncExternalStore } from 'react';
import { currentStreamSession, subscribeStreamAdapter } from './stream-adapter';
import { isHybridNativePresentation } from './prototype';

export function useNativeStreamAvailability(): (peer: string | undefined, legacy?: boolean) => boolean {
  const snapshot = useSyncExternalStore(subscribeStreamAdapter, () => currentStreamSession()?.state() ?? null, () => null);
  return useMemo(() => (peer, legacy = false) => isHybridNativePresentation()
    ? !!peer && (snapshot?.sources.some(source => source.peer === peer) ?? false) : legacy, [snapshot]);
}
