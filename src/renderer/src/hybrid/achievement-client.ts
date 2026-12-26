import type { AchievementsPayload, HiddenAchievementPayload } from '../achievements';

export interface AchievementContext { generation: number; owner: string }
export interface AchievementProposal { revision: number; userId: string | null }
type RecordValue = Record<string, unknown>;
type Request = (request: RecordValue) => Promise<RecordValue>;

export class AchievementQueryCancelled extends Error {
  constructor() { super('achievement-query-cancelled'); }
}

export class AchievementQueryFailed extends Error {
  constructor() { super('achievement-query-failed'); }
}

const invalid = (): Error => new Error('achievement-protocol-invalid');
const object = (value: unknown): RecordValue => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw invalid();
  return value as RecordValue;
};
const text = (value: unknown, maximum = 256, identifier = true): string => {
  if (typeof value !== 'string' || new TextEncoder().encode(value).length > maximum
    || (identifier ? !value.trim() || /[\u0000-\u001f\u007f-\u009f]/.test(value) : value.includes('\0'))) throw invalid();
  return value;
};
const number = (value: unknown, maximum = Number.MAX_SAFE_INTEGER): number => {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > maximum) throw invalid();
  return value;
};
const ids = (value: unknown): string[] => {
  if (!Array.isArray(value) || value.length > 2048) throw invalid();
  const result = value.map(value => text(value));
  if (new Set(result).size !== result.length) throw invalid();
  return result;
};
const standard = new Set(['first_channel', 'soul_1', 'soul_2', 'soul_3', 'marathon', 'malysheva', 'streamer', 'crowd', 'collector', 'modnik', 'victim', 'first_call', 'same_wave', 'gossip', 'busy', 'first_friend', 'magnet', 'party_host', 'popular']);

export function decodeAchievementProposal(value: unknown): AchievementProposal {
  const item = object(value);
  const revision = number(item.revision, 0xffffffff);
  if (!Number.isInteger(revision) || revision === 0 || item.userId === undefined) throw invalid();
  return { revision, userId: item.userId === null ? null : text(item.userId) };
}

export function decodeHiddenDefinition(value: unknown): HiddenAchievementPayload {
  const def = object(value);
  const id = text(def.id), maxValue = number(def.maxValue);
  if (standard.has(id) || maxValue === 0 || (def.unit != null && def.unit !== 'min')
    || (def.category != null && !['voice', 'calls', 'social', 'hidden'].includes(text(def.category)))) throw invalid();
  return {
    id, maxValue, icon: text(def.icon, 64, false), statKey: text(def.statKey),
    titleRu: text(def.titleRu, 4096, false), descriptionRu: text(def.descriptionRu, 4096, false),
    titleEn: text(def.titleEn, 4096, false), descriptionEn: text(def.descriptionEn, 4096, false),
    ...(def.unit === 'min' ? { unit: 'min' as const } : {}),
    ...(def.category != null ? { category: def.category as HiddenAchievementPayload['category'] } : {})
  };
}

export function decodeAchievementUnlocked(value: unknown): { id: string; hiddenDef: HiddenAchievementPayload | null } {
  const item = object(value);
  const id = text(item.id);
  const hiddenDef = item.hiddenDef == null ? null : decodeHiddenDefinition(item.hiddenDef);
  if (hiddenDef && hiddenDef.id !== id) throw invalid();
  return { id, hiddenDef };
}

export function decodeAchievements(value: unknown): AchievementsPayload {
  const item = object(value);
  if (new TextEncoder().encode(JSON.stringify(item)).length > 512 * 1024) throw invalid();
  const stats = Object.create(null) as Record<string, number>;
  const entries = Object.entries(object(item.stats));
  if (entries.length > 128) throw invalid();
  for (const [key, value] of entries) stats[text(key)] = number(value);
  const totalHiddenCount = number(item.totalHiddenCount, 256);
  if (!Number.isInteger(totalHiddenCount) || !Array.isArray(item.unlockedHiddenDefs) || item.unlockedHiddenDefs.length > 256) throw invalid();
  const unlockedHiddenDefs: HiddenAchievementPayload[] = item.unlockedHiddenDefs.map(decodeHiddenDefinition);
  if (new Set(unlockedHiddenDefs.map(def => def.id)).size !== unlockedHiddenDefs.length) throw invalid();
  return { stats, unlockedIds: ids(item.unlockedIds), visitedChannelIds: ids(item.visitedChannelIds), totalHiddenCount, unlockedHiddenDefs };
}

interface Active {
  context: AchievementContext;
  revision: number;
  userId: string | null;
  cancel: () => void;
  sent: boolean;
  acknowledged: boolean;
  data: AchievementsPayload | null;
}

export class AchievementsClient {
  private revision = 0;
  private active: Active | null = null;
  private retained: Promise<void> | null = null;
  private disposed = false;

  constructor(
    private readonly request: Request,
    private readonly context: () => AchievementContext | null,
    private readonly visible: (userId: string | null, owner: string) => boolean,
    private readonly display: (data: AchievementsPayload | null) => void,
    private readonly failed: (error: unknown) => Promise<void>,
  ) {}

  private current(active: Active): boolean {
    const context = this.context();
    return !this.disposed && this.active === active && context?.generation === active.context.generation
      && context.owner === active.context.owner && this.visible(active.userId, context.owner);
  }

  observe(): void {
    if (this.active && !this.current(this.active)) this.close();
  }

  close(): void {
    const active = this.active;
    this.active = null;
    this.display(null);
    if (!active) return;
    active.cancel();
    if (active.sent && this.context()?.generation === active.context.generation) {
      void this.request({ kind: 'close-achievements', generation: active.context.generation, revision: active.revision })
        .then(reply => { if (reply.kind !== 'achievement-closed' || typeof reply.closed !== 'boolean') throw invalid(); })
        .catch(error => this.context()?.generation === active.context.generation ? this.failed(error) : undefined);
    }
  }

  read(userId: string | null): Promise<AchievementsPayload> {
    this.close();
    const context = this.context();
    if (this.disposed || !context || !this.visible(userId, context.owner)) return Promise.reject(new AchievementQueryCancelled());
    if (userId !== null) text(userId);
    if (this.revision >= 0xffffffff) return Promise.reject(new AchievementQueryFailed());
    let cancel!: () => void;
    const cancelled = new Promise<never>((_, reject) => { cancel = () => reject(new AchievementQueryCancelled()); });
    const active: Active = { context, revision: ++this.revision, userId, cancel, sent: false, acknowledged: false, data: null };
    this.active = active;
    const load = async (): Promise<AchievementsPayload> => {
      if (this.retained) await this.retained;
      if (!this.current(active)) throw new AchievementQueryCancelled();
      active.sent = true;
      const response = this.request({ kind: 'achievements', generation: context.generation, revision: active.revision, userId });
      const retained = response.then(() => undefined, () => undefined);
      this.retained = retained;
      void retained.then(() => { if (this.retained === retained) this.retained = null; });
      try {
        const reply = await response;
        if (!this.current(active)) throw new AchievementQueryCancelled();
        const presentation = object(reply.presentation);
        const target = decodeAchievementProposal(presentation);
        if (reply.kind !== 'achievements' || target.revision !== active.revision || target.userId !== userId
          || typeof presentation.available !== 'boolean' || (!presentation.available && presentation.data !== null)) throw invalid();
        if (!presentation.available) throw new AchievementQueryFailed();
        const data = decodeAchievements(presentation.data);
        active.data = data;
        this.display(data);
        return data;
      } catch (error) {
        if (!this.current(active)) throw new AchievementQueryCancelled();
        await this.failed(error);
        throw new AchievementQueryFailed();
      }
    };
    return Promise.race([load(), cancelled]);
  }

  commit(data: AchievementsPayload, apply: (data: AchievementsPayload) => void): void {
    const active = this.active;
    if (active && this.current(active) && active.data === data) apply(data);
  }

  proposal(context: AchievementContext, proposal: AchievementProposal): void {
    const owner = this.context();
    if (!owner || owner.generation !== context.generation || owner.owner !== context.owner) return;
    const active = this.active;
    const accept = !!active && this.current(active) && active.context.generation === context.generation
      && active.context.owner === context.owner && active.revision === proposal.revision && active.userId === proposal.userId;
    if (accept && active.acknowledged) return;
    if (accept) active.acknowledged = true;
    if (this.context()?.generation !== context.generation) return;
    void this.request({ kind: 'acknowledge-achievements', generation: context.generation, revision: proposal.revision, accept })
      .then(reply => {
        if (reply.kind !== 'achievement-acknowledged' || typeof reply.accepted !== 'boolean') throw invalid();
        if (accept && !reply.accepted && this.current(active!)) throw new AchievementQueryFailed();
      }).catch(error => this.context()?.generation === context.generation ? this.failed(error) : undefined);
  }

  dispose(): void { this.close(); this.disposed = true; }
}
