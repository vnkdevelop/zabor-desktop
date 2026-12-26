import { AudioClient, type AudioContextOwner } from './audio-client';
import { invoke, isWindowHidden, subscribeWindowVisibility } from './platform';
import { reportPrototypeError, PrototypeOperationError } from './prototype';

let installed: AudioClient | null = null;
export const isAudioFixture = (): boolean => installed !== null;
export function audioClient(): AudioClient {
  if (!installed) throw new PrototypeOperationError();
  return installed;
}
export function installAudioFixture(context: () => AudioContextOwner | null): () => void {
  if (installed) throw new Error('audio-fixture-already-installed');
  const client = new AudioClient(invoke, context, isWindowHidden, reportPrototypeError);
  installed = client;
  const visibility = subscribeWindowVisibility(() => client.visibilityChanged());
  return () => {
    client.dispose();
    visibility();
    if (installed === client) installed = null;
  };
}
