import type {MediaFile} from './messages-api'

interface BlobCacheEntry {
  url: string
  blob: Blob
  size: number
  mime: string
}

const MAX_INFO_ENTRIES = 500
const MAX_URL_ENTRIES = 180
const MAX_URL_TOTAL_BYTES = 96 * 1024 * 1024
const MAX_CACHEABLE_BLOB_BYTES = 12 * 1024 * 1024
const MAX_PERSISTENT_BLOB_BYTES = 8 * 1024 * 1024
const MAX_PERSISTENT_ENTRIES = 250
const PERSISTENT_CACHE_NAME = 'wx2tg-media-v1'

const infoCache = new Map<string, MediaFile>()
const urlCache = new Map<string, BlobCacheEntry>()
const managedUrls = new Set<string>()
let totalCachedBytes = 0

function persistentCacheKey(path: string): string {
  // Use a same-origin synthetic path under CacheStorage so private media stays isolated to this origin.
  return `/__wx2tg_media_cache__${path.startsWith('/') ? path : `/${path}`}`
}

function canUseCacheStorage(): boolean {
  return typeof window !== 'undefined' && typeof window.caches !== 'undefined'
}

export function getCachedMediaInfo(cacheKey: string): MediaFile | null {
  const hit = infoCache.get(cacheKey)
  if (!hit) return null
  // Refresh LRU order
  infoCache.delete(cacheKey)
  infoCache.set(cacheKey, hit)
  return hit
}

export function setCachedMediaInfo(cacheKey: string, file: MediaFile): void {
  if (infoCache.has(cacheKey)) infoCache.delete(cacheKey)
  infoCache.set(cacheKey, file)
  while (infoCache.size > MAX_INFO_ENTRIES) {
    const oldest = infoCache.keys().next().value
    if (oldest === undefined) break
    infoCache.delete(oldest)
  }
}

export function getCachedMediaUrl(path: string): string | null {
  const hit = urlCache.get(path)
  if (!hit) return null
  urlCache.delete(path)
  urlCache.set(path, hit)
  return hit.url
}

export function getCachedMediaBlob(path: string): Blob | null {
  const hit = urlCache.get(path)
  if (!hit) return null
  urlCache.delete(path)
  urlCache.set(path, hit)
  return hit.blob
}

export function isManagedMediaUrl(url: string): boolean {
  return Boolean(url) && managedUrls.has(url)
}

export function evictCachedMediaUrl(path: string): void {
  const existing = urlCache.get(path)
  if (existing) {
    urlCache.delete(path)
    managedUrls.delete(existing.url)
    totalCachedBytes = Math.max(0, totalCachedBytes - existing.size)
    URL.revokeObjectURL(existing.url)
  }
  if (canUseCacheStorage()) {
    void window.caches
      .open(PERSISTENT_CACHE_NAME)
      .then(cache => cache.delete(persistentCacheKey(path)))
      .catch(() => undefined)
  }
}

export function putCachedMediaBlob(path: string, blob: Blob, persist = true): string {
  const existing = urlCache.get(path)
  if (existing) {
    urlCache.delete(path)
    urlCache.set(path, existing)
    return existing.url
  }
  const objectUrl = URL.createObjectURL(blob)
  const size = blob.size || 0
  const shouldCacheMemory = size > 0 && size <= MAX_CACHEABLE_BLOB_BYTES
  if (shouldCacheMemory) {
    urlCache.set(path, {url: objectUrl, blob, size, mime: blob.type || ''})
    managedUrls.add(objectUrl)
    totalCachedBytes += size
    while (urlCache.size > MAX_URL_ENTRIES || totalCachedBytes > MAX_URL_TOTAL_BYTES) {
      const oldestKey = urlCache.keys().next().value
      if (oldestKey === undefined || oldestKey === path) break
      const oldest = urlCache.get(oldestKey)
      urlCache.delete(oldestKey)
      if (oldest) {
        managedUrls.delete(oldest.url)
        totalCachedBytes = Math.max(0, totalCachedBytes - oldest.size)
        URL.revokeObjectURL(oldest.url)
      }
    }
  }
  if (persist && size > 0 && size <= MAX_PERSISTENT_BLOB_BYTES && canUseCacheStorage()) {
    const key = persistentCacheKey(path)
    const headers: HeadersInit = blob.type ? {'Content-Type': blob.type} : {}
    void window.caches
      .open(PERSISTENT_CACHE_NAME)
      .then(async cache => {
        await cache.put(key, new Response(blob, {headers}))
        const keys = await cache.keys()
        if (keys.length > MAX_PERSISTENT_ENTRIES) {
          const overflow = keys.length - MAX_PERSISTENT_ENTRIES
          await Promise.all(keys.slice(0, overflow).map(req => cache.delete(req)))
        }
      })
      .catch(() => undefined)
  }
  return objectUrl
}

export async function readPersistentMediaBlob(path: string): Promise<{url: string; blob: Blob} | null> {
  const mem = urlCache.get(path)
  if (mem) {
    urlCache.delete(path)
    urlCache.set(path, mem)
    return {url: mem.url, blob: mem.blob}
  }
  if (!canUseCacheStorage()) return null
  try {
    const cache = await window.caches.open(PERSISTENT_CACHE_NAME)
    const match = await cache.match(persistentCacheKey(path))
    if (!match) return null
    const blob = await match.blob()
    if (!blob.size) return null
    const url = putCachedMediaBlob(path, blob, false)
    return {url, blob}
  } catch {
    return null
  }
}

export async function readPersistentMediaUrl(path: string): Promise<string | null> {
  const hit = await readPersistentMediaBlob(path)
  return hit ? hit.url : null
}

export function clearMediaCache(): void {
  infoCache.clear()
  for (const entry of urlCache.values()) {
    URL.revokeObjectURL(entry.url)
  }
  urlCache.clear()
  managedUrls.clear()
  totalCachedBytes = 0
  if (canUseCacheStorage()) {
    void window.caches.delete(PERSISTENT_CACHE_NAME).catch(() => undefined)
  }
}
