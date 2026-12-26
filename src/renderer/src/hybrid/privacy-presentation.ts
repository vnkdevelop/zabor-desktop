import { useEffect, useRef, useState } from 'react';
import { useAppStore } from '../store/useAppStore';
import { accountAudioContext, getNativeRelayOnly, setNativeRelayOnly } from './signalr';
import { reportDesktopError } from './prototype';

export function useNativeRelayPrivacy(present: (enabled: boolean) => void, active = true) {
  const owner = useAppStore(state => state.currentUser?.id);
  const generation = accountAudioContext()?.generation;
  const [available, setAvailable] = useState(false);
  const [pending, setPending] = useState(false);
  const revision = useRef(0);
  const writing = useRef(false);
  useEffect(() => {
    const current = ++revision.current;
    const context = accountAudioContext();
    setAvailable(false);
    setPending(false);
    writing.current = false;
    if (active && context && context.owner === owner) {
      void getNativeRelayOnly().then(enabled => {
        const latest = accountAudioContext();
        if (current !== revision.current || latest?.generation !== context.generation || latest.owner !== context.owner) return;
        present(enabled);
        setAvailable(true);
      }).catch(error => {
        const latest = accountAudioContext();
        if (current === revision.current && latest?.generation === context.generation && latest.owner === context.owner) reportDesktopError(error);
      });
    }
    return () => { revision.current++; };
  }, [owner, generation, present, active]);

  const setEnabled = async (enabled: boolean): Promise<boolean> => {
    const current = revision.current;
    const context = accountAudioContext();
    if (!available || writing.current || !context || context.owner !== owner) return false;
    writing.current = true;
    setPending(true);
    try {
      await setNativeRelayOnly(enabled);
      const latest = accountAudioContext();
      if (current !== revision.current || latest?.generation !== context.generation || latest.owner !== context.owner) return false;
      present(enabled);
      return true;
    } catch (error) {
      const latest = accountAudioContext();
      if (current === revision.current && latest?.generation === context.generation && latest.owner === context.owner) {
        setAvailable(false);
        reportDesktopError(error);
        try {
          const effective = await getNativeRelayOnly();
          const latest = accountAudioContext();
          if (current === revision.current && latest?.generation === context.generation && latest.owner === context.owner) {
            present(effective);
            setAvailable(true);
          }
        } catch { }
      }
      return false;
    } finally {
      if (current === revision.current) { writing.current = false; setPending(false); }
    }
  };
  return { available, pending, setEnabled };
}
