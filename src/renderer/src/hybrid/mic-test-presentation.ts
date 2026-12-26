import { useEffect } from 'react';
import { audioClient, isAudioFixture } from './audio';
import type { MicTestSnapshot } from './audio-client';

export function useNativeMicTestPresentation(
  setStage: (stage: MicTestSnapshot['stage']) => void,
  setIssue: (issue: MicTestSnapshot['issue']) => void,
  setDuration: (duration: number) => void,
  setPosition: (position: number) => void,
  setPlaying: (playing: boolean) => void,
): void {
  useEffect(() => {
    if (!isAudioFixture()) return;
    const client = audioClient();
    return client.subscribeMicTestState(snapshot => {
      if (snapshot.stage !== 'idle' || !client.isMicTestRecording()) setStage(snapshot.stage);
      setIssue(snapshot.issue);
      setDuration(snapshot.durationSeconds);
      setPosition(snapshot.positionSeconds);
      setPlaying(snapshot.playing);
    });
  }, [setStage, setIssue, setDuration, setPosition, setPlaying]);
}
