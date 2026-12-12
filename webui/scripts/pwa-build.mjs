import fs from 'node:fs'
import path from 'node:path'
import {createHash} from 'node:crypto'
import {fileURLToPath} from 'node:url'

const publicFiles = [
  'index.html',
  'manifest.webmanifest',
  'favicon.svg',
  'theme-init.js',
  'icons/icon-192.png',
  'icons/icon-512.png',
  'icons/maskable-512.png',
  'icons/apple-touch-icon.png',
]
const hashedAsset = /^\/assets\/[a-zA-Z0-9_-]+-[a-zA-Z0-9_-]{6,}\.(?:js|css|woff2?|png|svg|webp|jpg|jpeg|gif|ico)$/

function worker({cacheName, urls, assetPattern}) {
  const prefix = 'wechat2tg-public-'
  const allowed = new Set(urls)
  const hashed = new RegExp(assetPattern)
  const routes = new Set(['/', '/chat', '/manage'])
  const generations = async () => (await caches.keys()).filter(name => name.startsWith(prefix))
  const stateCache = 'wechat2tg-pwa-state'
  const stateKey = '/.pwa-active-generation'
  const readState = async () => {
    const response = await (await caches.open(stateCache)).match(stateKey)
    return response ? response.json() : {}
  }

  self.addEventListener('install', event => {
    event.waitUntil((async () => {
      const existed = await caches.has(cacheName)
      const cache = await caches.open(cacheName)
      try {
        await cache.addAll(urls.map(url => new Request(new URL(url, self.location.origin), {
          credentials: 'omit', cache: 'reload', redirect: 'error',
        })))
      } catch (error) {
        if (!existed) await caches.delete(cacheName)
        throw error
      }
    })())
  })
  self.addEventListener('message', event => {
    if (event.data?.type === 'SKIP_WAITING') event.waitUntil(self.skipWaiting())
  })
  self.addEventListener('activate', event => {
    event.waitUntil((async () => {
      const state = await readState()
      const previous = state.current === cacheName ? state.previous : state.current
      await (await caches.open(stateCache)).put(stateKey, new Response(JSON.stringify({current: cacheName, previous})))
      await Promise.all((await generations()).filter(name => name !== cacheName && name !== previous)
        .map(name => caches.delete(name)))
    })())
  })
  self.addEventListener('fetch', event => {
    const request = event.request
    const url = new URL(request.url)
    if (request.method !== 'GET' || url.origin !== self.location.origin || request.url.includes('?')
      || request.headers.has('Authorization') || request.headers.has('Range')) return
    if (request.mode === 'navigate') {
      if (!routes.has(url.pathname)) return
      event.respondWith((async () => {
        try { return await fetch(request) }
        catch (error) {
          const shell = await (await caches.open(cacheName)).match('/index.html')
          if (shell) return shell
          throw error
        }
      })())
      return
    }
    if (!allowed.has(url.pathname) && !hashed.test(url.pathname)) return
    event.respondWith((async () => {
      if (allowed.has(url.pathname)) {
        const response = await (await caches.open(cacheName)).match(url.pathname)
        if (response) return response
      } else {
        const {previous} = await readState()
        if (previous?.startsWith(prefix) && await caches.has(previous)) {
          const response = await (await caches.open(previous)).match(url.pathname)
          if (response) return response
        }
      }
      return fetch(request)
    })())
  })
}

export function generateServiceWorker(directory) {
  const assetsDir = path.join(directory, 'assets')
  const assets = fs.existsSync(assetsDir)
    ? fs.readdirSync(assetsDir).map(name => 'assets/' + name).filter(name => hashedAsset.test('/' + name))
    : []
  const presentPublic = publicFiles.filter(file => fs.existsSync(path.join(directory, file)))
  const files = [...presentPublic, ...assets].sort()
  const hash = createHash('sha256').update(worker.toString()).update(hashedAsset.source)
  for (const file of files) {
    const bytes = fs.readFileSync(path.join(directory, file))
    hash.update(JSON.stringify([file, bytes.length])).update(bytes)
  }
  const cacheName = 'wechat2tg-public-' + hash.digest('hex').slice(0, 24)
  const urls = files.map(file => '/' + file)
  const script = '(' + worker.toString() + ')(' + JSON.stringify({cacheName, urls, assetPattern: hashedAsset.source}) + ')\n'
  fs.writeFileSync(path.join(directory, 'sw.js'), script)
  return {cacheName, urls}
}

const distDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../dist')
generateServiceWorker(distDir)
