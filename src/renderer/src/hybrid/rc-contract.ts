export interface RcContext {
  accountGeneration: number;
  viewGeneration: number;
  owner: string;
}

export interface RcReference { handle: string; sourceHandle: string; peer: string }
export type RcPhase = 'inactive' | 'requesting' | 'accepted' | 'ready' | 'releasing' | 'released' | 'failed';
export interface RcProjection {
  context: RcContext;
  revision: number;
  target: RcReference | null;
  phase: RcPhase;
  hostActive: boolean;
  confined: boolean;
  cleanup: 'pending' | 'restored' | 'failed';
  host: RcReference | null;
}

export type RcInput = { kind: 'move'; x: number; y: number }
  | { kind: 'mouse'; button: number; down: boolean }
  | { kind: 'wheel'; vertical: number; horizontal: number }
  | { kind: 'key'; vk: number; down: boolean; modifiers: number };
export type RcOperation = { kind: 'start' | 'stop' | 'reset' | 'revoke-host' }
  | { kind: 'confine'; confined: boolean } | { kind: 'input'; input: RcInput };
export interface RcAction { context: RcContext; handle: string; sourceHandle: string; sequence: number; operation: RcOperation }

function row(value: unknown, fields: string[]): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === fields.length && fields.every(field => Object.prototype.hasOwnProperty.call(value, field));
}

function generation(value: unknown): value is number { return Number.isInteger(value) && (value as number) > 0 && (value as number) <= 0xffffffff; }
function id(value: unknown): value is string { return typeof value === 'string' && value.length > 0 && new TextEncoder().encode(value).length <= 4096 && !/[\u0000-\u001f\u007f-\u009f]/u.test(value); }
export function opaqueRcHandle(value: unknown): value is string { return typeof value === 'string' && /^[0-9a-f]{32}$/.test(value); }
export function sameRcContext(left: RcContext, right: RcContext): boolean { return left.accountGeneration === right.accountGeneration && left.viewGeneration === right.viewGeneration && left.owner === right.owner; }
export function validRcContext(value: unknown): value is RcContext {
  return row(value, ['accountGeneration', 'viewGeneration', 'owner']) && generation(value.accountGeneration) && generation(value.viewGeneration) && id(value.owner);
}

function reference(value: unknown): value is RcReference | null {
  return value === null || (row(value, ['handle', 'sourceHandle', 'peer']) && opaqueRcHandle(value.handle)
    && opaqueRcHandle(value.sourceHandle) && value.handle !== value.sourceHandle && id(value.peer));
}

export function readRcReference(value: unknown): RcReference {
  if (!reference(value) || !value) throw new Error('invalid-native-rc-reference');
  return Object.freeze({ ...value });
}

export function readRcCleanup(value: unknown, context: RcContext): void {
  if (!row(value, ['context', 'cleanupComplete']) || !validRcContext(value.context)
    || !sameRcContext(value.context, context) || value.cleanupComplete !== true) throw new Error('invalid-native-rc-cleanup-receipt');
}

export function readRcProjection(value: unknown): RcProjection {
  if (!row(value, ['context', 'revision', 'target', 'phase', 'hostActive', 'confined', 'cleanup', 'host'])
    || !validRcContext(value.context) || !generation(value.revision) || !reference(value.target) || !reference(value.host)
    || !['inactive', 'requesting', 'accepted', 'ready', 'releasing', 'released', 'failed'].includes(value.phase as string)
    || typeof value.hostActive !== 'boolean' || typeof value.confined !== 'boolean'
    || !['pending', 'restored', 'failed'].includes(value.cleanup as string)
    || (value.target && value.target.peer === value.context.owner) || (value.host && value.host.peer === value.context.owner)
    || (value.target && value.host) || (value.confined && value.phase !== 'ready')) throw new Error('invalid-native-rc-projection');
  return Object.freeze({ ...value, context: Object.freeze({ ...value.context }),
    target: value.target && Object.freeze({ ...value.target }), host: value.host && Object.freeze({ ...value.host }) }) as unknown as RcProjection;
}

export function readRcSubmission(value: unknown, action: RcAction): void {
  if (!row(value, ['context', 'handle', 'sourceHandle', 'sequence', 'kind']) || !validRcContext(value.context)
    || !sameRcContext(value.context, action.context) || value.handle !== action.handle || value.sourceHandle !== action.sourceHandle
    || value.sequence !== action.sequence || value.kind !== 'submitted') throw new Error('invalid-native-rc-submission');
}

export function validRcInput(input: RcInput): boolean {
  const integer = (value: number, min: number, max: number) => Number.isInteger(value) && value >= min && value <= max;
  switch (input.kind) {
    case 'move': return Number.isFinite(input.x) && Number.isFinite(input.y) && input.x >= 0 && input.x <= 1 && input.y >= 0 && input.y <= 1;
    case 'mouse': return integer(input.button, 0, 2) && typeof input.down === 'boolean';
    case 'wheel': return integer(input.vertical, -32768, 32767) && integer(input.horizontal, -32768, 32767);
    case 'key': return integer(input.vk, 0, 65535) && integer(input.modifiers, 0, 15) && typeof input.down === 'boolean';
  }
}
