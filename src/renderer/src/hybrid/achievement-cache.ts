import type { AchievementsPayload, HiddenAchievementPayload } from '../achievements';

let definitions = new Map<string, HiddenAchievementPayload>();

export function presentHiddenAchievements(data: AchievementsPayload | null): void {
  const next = new Map<string, HiddenAchievementPayload>();
  if (data) {
    const unlocked = new Set(data.unlockedIds);
    for (const def of data.unlockedHiddenDefs ?? []) if (unlocked.has(def.id)) next.set(def.id, def);
  }
  if (next.size > 256) throw new Error('achievement-display-limit');
  definitions = next;
}

export function cacheNativeHiddenAchievement(def: HiddenAchievementPayload): void {
  if (definitions.size >= 256 && !definitions.has(def.id)) return;
  const next = new Map(definitions);
  next.set(def.id, def);
  definitions = next;
}

export function getNativeHiddenAchievement(id: string): HiddenAchievementPayload | undefined {
  return definitions.get(id);
}
