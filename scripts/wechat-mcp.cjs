#!/usr/bin/env node
'use strict'
// Zero-dependency local stdio <-> HTTP JSON-RPC 2.0 MCP bridge for wechat2tg-rs.
// Requires Node.js 20+ (built-in fetch). stdout is strictly reserved for MCP JSON-RPC frames.

const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const readline = require('node:readline')

const MAX_DOWNLOAD_BYTES = 2 * 1024 * 1024 * 1024
const DOWNLOAD_TIMEOUT_MS = 600000

async function loadConfig() {
  if (!process.env.WECHAT_MCP_URL) throw new Error('Set WECHAT_MCP_URL')
  const endpoint = new URL(process.env.WECHAT_MCP_URL)
  if (!['http:', 'https:'].includes(endpoint.protocol) || endpoint.username || endpoint.password || endpoint.search || endpoint.hash) {
    throw new Error('Invalid MCP URL')
  }
  if (endpoint.protocol === 'http:' && !['127.0.0.1', 'localhost', '[::1]'].includes(endpoint.hostname)) {
    throw new Error('Use HTTPS or a loopback SSH tunnel')
  }
  const token = process.env.WECHAT_MCP_TOKEN
    || (process.env.WECHAT_MCP_TOKEN_FILE ? (await fs.readFile(process.env.WECHAT_MCP_TOKEN_FILE, 'utf8')).trim() : '')
  if (token.length < 16) throw new Error('Set WECHAT_MCP_TOKEN or WECHAT_MCP_TOKEN_FILE')
  return {endpoint, headers: {Authorization: `Bearer ${token}`}}
}

async function rpcCall(cfg, payload, timeoutMs = 120000) {
  const res = await fetch(cfg.endpoint, {
    method: 'POST',
    headers: {...cfg.headers, 'Content-Type': 'application/json'},
    body: JSON.stringify(payload),
    redirect: 'error',
    signal: AbortSignal.timeout(timeoutMs),
  })
  if (res.status === 202 || res.status === 204) return null
  const text = await res.text()
  if (!res.ok) throw new Error(`Remote MCP HTTP ${res.status}: ${text.slice(0, 160)}`)
  return text ? JSON.parse(text) : null
}

async function handleMessage(cfg, msg) {
  const isNotification = msg.id === undefined
  if (msg.method === 'tools/list') {
    const resp = await rpcCall(cfg, msg)
    if (resp?.result?.tools && Array.isArray(resp.result.tools)) {
      for (const tool of resp.result.tools) {
        if (tool.name === 'wechat_send_media' && tool.inputSchema?.properties) {
          tool.inputSchema.properties.filePath = {type: 'string', description: 'Absolute local file path; mutually exclusive with attachmentId'}
          tool.inputSchema.properties.asVoice = {type: 'boolean', description: 'Convert uploaded audio to WeChat voice'}
          if (Array.isArray(tool.inputSchema.required)) {
            tool.inputSchema.required = tool.inputSchema.required.filter(x => x !== 'attachmentId')
          }
          tool.description = (tool.description || '') + ' Local bridge accepts filePath instead of attachmentId.'
        }
        if (tool.name === 'wechat_download_attachment' && tool.inputSchema?.properties) {
          tool.inputSchema.properties.outputPath = {type: 'string', description: 'Absolute destination file path; existing files are never overwritten'}
          tool.description = (tool.description || '') + ' Saves to local disk and returns localPath.'
        }
      }
    }
    return resp
  }

  if (msg.method === 'tools/call') {
    try {
      const name = msg.params?.name
      const args = {...(msg.params?.arguments || {})}
      if (name === 'wechat_send_media') {
        if (Boolean(args.filePath) === Boolean(args.attachmentId)) {
          throw new Error('Provide exactly one filePath or attachmentId')
        }
        if (args.filePath) {
          if (typeof args.filePath !== 'string' || !path.isAbsolute(args.filePath)) {
            throw new Error('filePath must be absolute')
          }
          const handle = await fs.open(args.filePath, 'r')
          try {
            const stat = await handle.stat()
            if (!stat.isFile() || !stat.size || stat.size > 50 * 1024 * 1024) {
              throw new Error('File must be between 1 byte and 50 MiB')
            }
            const body = await handle.readFile()
            const uploadUrl = new URL('/mcp/media', cfg.endpoint)
            uploadUrl.searchParams.set('name', path.basename(args.filePath))
            uploadUrl.searchParams.set('type', args.asVoice ? 'voice' : 'auto')
            const up = await fetch(uploadUrl, {
              method: 'POST',
              headers: {...cfg.headers, 'Content-Type': 'application/octet-stream'},
              body,
              redirect: 'error',
              signal: AbortSignal.timeout(120000),
            })
            if (!up.ok) throw new Error(`Upload failed (${up.status})`)
            args.attachmentId = (await up.json()).id
          } finally {
            await handle.close()
          }
        }
        delete args.filePath
        delete args.asVoice
      }

      const outputPath = args.outputPath
      delete args.outputPath
      const rpcTimeout = name === 'wechat_download_attachment' ? DOWNLOAD_TIMEOUT_MS : 120000
      const resp = await rpcCall(cfg, {...msg, params: {...msg.params, arguments: args}}, rpcTimeout)
      if (name !== 'wechat_download_attachment' || resp?.error || resp?.result?.isError) return resp

      const textEntry = resp?.result?.content?.find(c => c.type === 'text')
      const file = textEntry ? JSON.parse(textEntry.text) : null
      if (!file || !/^\/mcp\/media\/[a-zA-Z0-9_-]{8,80}$/.test(file.downloadPath || '') || typeof file.size !== 'number' || file.size < 0 || file.size > MAX_DOWNLOAD_BYTES) {
        throw new Error('Invalid download descriptor')
      }
      let localPath = outputPath
      if (localPath) {
        if (typeof localPath !== 'string' || !path.isAbsolute(localPath)) {
          throw new Error('outputPath must be absolute')
        }
      } else {
        const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'wechat-mcp-'))
        const safeName = path.basename(String(file.name || '').replace(/\\/g, '/')).replace(/[<>:"|?*\x00-\x1f]/g, '_') || 'attachment.bin'
        localPath = path.join(dir, safeName)
      }
      const dest = await fs.open(localPath, 'wx', 0o600)
      let ok = false
      try {
        const dl = await fetch(new URL(file.downloadPath, cfg.endpoint), {
          headers: cfg.headers,
          redirect: 'error',
          signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS),
        })
        if (!dl.ok || !dl.body) throw new Error(`Download failed (${dl.status})`)
        let total = 0
        for await (const chunk of dl.body) {
          const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
          total += buf.length
          if (total > MAX_DOWNLOAD_BYTES) throw new Error('Download exceeds 2 GiB')
          let written = 0
          while (written < buf.length) {
            written += (await dest.write(buf, written, buf.length - written)).bytesWritten
          }
        }
        if (total !== file.size) throw new Error('Incomplete download')
        ok = true
      } finally {
        await dest.close()
        if (!ok) await fs.unlink(localPath).catch(() => undefined)
      }
      const content = [{type: 'text', text: JSON.stringify({...file, localPath})}]
      if (/^image\/(png|jpeg|webp|gif)$/.test(file.mime || '') && file.size <= 10 * 1024 * 1024) {
        content.push({type: 'image', mimeType: file.mime, data: (await fs.readFile(localPath)).toString('base64')})
      }
      return {jsonrpc: '2.0', id: msg.id, result: {content}}
    } catch (err) {
      return {
        jsonrpc: '2.0',
        id: msg.id,
        result: {isError: true, content: [{type: 'text', text: String(err?.message || 'operationFailed').slice(0, 200)}]},
      }
    }
  }

  const forwarded = await rpcCall(cfg, msg)
  return isNotification ? null : forwarded
}

async function main() {
  const cfg = await loadConfig()
  const rl = readline.createInterface({input: process.stdin, crlfDelay: Infinity})
  for await (const line of rl) {
    const trimmed = line.trim()
    if (!trimmed) continue
    let parsed
    try {
      parsed = JSON.parse(trimmed)
    } catch {
      process.stdout.write(JSON.stringify({jsonrpc: '2.0', id: null, error: {code: -32700, message: 'Parse error'}}) + '\n')
      continue
    }
    try {
      const out = await handleMessage(cfg, parsed)
      if (out !== null && out !== undefined && parsed.id !== undefined) {
        process.stdout.write(JSON.stringify(out) + '\n')
      }
    } catch (err) {
      if (parsed.id !== undefined) {
        process.stdout.write(JSON.stringify({
          jsonrpc: '2.0',
          id: parsed.id,
          error: {code: -32000, message: String(err?.message || 'MCP bridge error').slice(0, 200)},
        }) + '\n')
      }
    }
  }
}

main().catch(() => {
  process.stderr.write('WeChat MCP bridge failed. Check WECHAT_MCP_URL and WECHAT_MCP_TOKEN.\n')
  process.exit(1)
})
