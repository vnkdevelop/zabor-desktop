import type { AccountClient } from './account-client';
import type { AudioSettingsPayload } from '../services/signalr';

type StartupClient = Pick<AccountClient, 'resumeSession' | 'audioContext' | 'loadAudioSettings' | 'getJokeOfTheDay' | 'lastConnectionError' | 'lastAuthThrottleMessage'> & Partial<Pick<AccountClient, 'connect'>>;

export interface StartupPresentation {
  restored(settings: AudioSettingsPayload, joke: string): void;
  empty(): void;
  failed(key: string, message: string | null): void;
  finished(): void;
}

export function startStartupPresentation(client: StartupClient, presentation: StartupPresentation, installed: () => boolean, connectEmpty = false): () => void {
  let active = true;
  let owner = client.audioContext();
  const current = () => {
    if (!active || !installed()) return false;
    const latest = client.audioContext();
    return owner ? latest?.owner === owner.owner && latest.generation === owner.generation : latest === null;
  };
  const failed = () => presentation.failed(client.lastConnectionError ?? 'validation.connectionError', client.lastAuthThrottleMessage);
  void (async () => {
    try {
      const result = await client.resumeSession();
      if (!active || !installed()) return;
      if (result === 'restored') owner = client.audioContext();
      if (!current()) return;
      if (result === 'network') { failed(); return; }
      if (result === 'empty') {
        if (connectEmpty && client.connect && !await client.connect()) { if (current()) failed(); return; }
        if (!current()) return;
        if (!client.audioContext()) presentation.empty();
        return;
      }
      if (!owner) { failed(); return; }
      const [settings, joke] = await Promise.all([client.loadAudioSettings(), client.getJokeOfTheDay()]);
      if (!current()) return;
      presentation.restored(settings, joke);
    } catch {
      if (current()) failed();
    } finally {
      if (current()) presentation.finished();
    }
  })();
  return () => { active = false; };
}
