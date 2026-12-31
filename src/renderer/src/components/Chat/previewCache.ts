const MAX_CACHED_PREVIEWS = 48;
const MAX_CACHED_PREVIEW_BYTES = 64 * 1024 * 1024;

interface CachedPreviewEntry {
  url: string;
  bytes: number;
}

const previewCache = new Map<string, CachedPreviewEntry>();
let previewCacheBytes = 0;

function estimatePreviewBytes(url: string): number {
  return url.length * 2;
}

function revokeIfBlob(url: string): void {
  if (url.startsWith('blob:')) URL.revokeObjectURL(url);
}

function previewCacheKey(ownerId: string, peerId: string, messageId: string, storedName: string): string {
  return `${ownerId}:${peerId}:${messageId}:${storedName}`;
}

export function getCachedPreview(ownerId: string, peerId: string, messageId: string, storedName: string): string | undefined {
  const key = previewCacheKey(ownerId, peerId, messageId, storedName);
  const entry = previewCache.get(key);
  if (!entry) return undefined;
  previewCache.delete(key);
  previewCache.set(key, entry);
  return entry.url;
}

export function putCachedPreview(ownerId: string, peerId: string, messageId: string, storedName: string, url: string, sizeBytes?: number): void {
  const key = previewCacheKey(ownerId, peerId, messageId, storedName);
  const existing = previewCache.get(key);
  if (existing) {
    previewCacheBytes -= existing.bytes;
    if (existing.url !== url) revokeIfBlob(existing.url);
    previewCache.delete(key);
  }
  const bytes = typeof sizeBytes === 'number' && Number.isFinite(sizeBytes) && sizeBytes > 0
    ? sizeBytes
    : estimatePreviewBytes(url);
  if (bytes > MAX_CACHED_PREVIEW_BYTES) return;
  previewCache.set(key, { url, bytes });
  previewCacheBytes += bytes;
  while (previewCache.size > MAX_CACHED_PREVIEWS || previewCacheBytes > MAX_CACHED_PREVIEW_BYTES) {
    const oldest = previewCache.entries().next().value;
    if (!oldest) break;
    const [oldestKey, oldestEntry] = oldest;
    previewCache.delete(oldestKey);
    previewCacheBytes -= oldestEntry.bytes;
    revokeIfBlob(oldestEntry.url);
  }
}

export function deleteCachedPreview(ownerId: string, peerId: string, messageId: string): void {
  const prefix = `${ownerId}:${peerId}:${messageId}:`;
  for (const [key, entry] of Array.from(previewCache.entries())) {
    if (!key.startsWith(prefix)) continue;
    previewCache.delete(key);
    previewCacheBytes -= entry.bytes;
    revokeIfBlob(entry.url);
  }
}

export function clearPeerCachedPreviews(ownerId: string, peerId: string): void {
  const prefix = `${ownerId}:${peerId}:`;
  for (const [key, entry] of Array.from(previewCache.entries())) {
    if (!key.startsWith(prefix)) continue;
    previewCache.delete(key);
    previewCacheBytes -= entry.bytes;
    revokeIfBlob(entry.url);
  }
}

export function clearAllCachedPreviews(): void {
  for (const entry of previewCache.values()) {
    revokeIfBlob(entry.url);
  }
  previewCache.clear();
  previewCacheBytes = 0;
}
