import { useEffect, useState } from 'react';
import { audioClient, isAudioFixture } from './audio';
import type { AudioDevice, AudioDevices } from './audio-client';
import { isWindowHidden, subscribeWindowVisibility } from './platform';

const empty: AudioDevices = { inputs: [], outputs: [] };

function sameDevices(current: AudioDevice[], next: AudioDevice[]): boolean {
  return current.length === next.length
    && current.every((device, index) => device.deviceId === next[index].deviceId && device.label === next[index].label);
}

export function useNativeAudioDevices(active: boolean): AudioDevices {
  const [devices, setDevices] = useState(empty);
  useEffect(() => {
    if (!active || !isAudioFixture()) return;
    const audio = audioClient();
    let disposed = false;
    let pending = false;
    const refresh = async () => {
      if (disposed || pending || isWindowHidden()) return;
      pending = true;
      try {
        const next = await audio.getAudioDevices();
        if (!disposed && !isWindowHidden()) {
          setDevices(current => sameDevices(current.inputs, next.inputs) && sameDevices(current.outputs, next.outputs) ? current : next);
        }
      } catch { } finally { pending = false; }
    };
    void refresh();
    const timer = window.setInterval(refresh, 2000);
    const unlisten = subscribeWindowVisibility(refresh);
    return () => { disposed = true; window.clearInterval(timer); unlisten(); };
  }, [active]);
  return active ? devices : empty;
}
