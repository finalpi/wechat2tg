import fs from 'node:fs'
import {createHash,timingSafeEqual,webcrypto} from 'node:crypto'
import type {IncomingMessage,ServerResponse} from 'node:http'
import type {MessageCenterAdapter} from '../webui/messages'
import {McpSettings} from './settings'

// Node 18 exposes Web Crypto through node:crypto but not always globally.
if(!globalThis.crypto)Object.defineProperty(globalThis,'crypto',{value:webcrypto,configurable:true})

type McpRuntime = {
    StreamableHTTPServerTransport: typeof import('@modelcontextprotocol/sdk/server/streamableHttp.js').StreamableHTTPServerTransport
    createWechatMcp: typeof import('./tools').createWechatMcp
}
let mcpRuntime: McpRuntime | undefined
function loadMcpRuntime(): McpRuntime {
    if (!mcpRuntime) {
        // Defer loading @modelcontextprotocol/sdk, hono, and zod until MCP is actively called.
        // eslint-disable-next-line @typescript-eslint/no-var-requires
        const {StreamableHTTPServerTransport} = require('@modelcontextprotocol/sdk/server/streamableHttp.js')
        // eslint-disable-next-line @typescript-eslint/no-var-requires
        const {createWechatMcp} = require('./tools')
        mcpRuntime = {StreamableHTTPServerTransport, createWechatMcp}
    }
    return mcpRuntime
}

function allowedMcpHost(hostHeader:string|undefined,configuredEndpoint?:string):boolean {
    if(!hostHeader)return false
    let parsed:URL
    try{parsed = new URL(`http://${hostHeader}`)}catch{return false}
    const hostname = parsed.hostname.toLowerCase()
    if(['localhost','127.0.0.1','[::1]','::1'].includes(hostname))return true
    if(configuredEndpoint){
        try{return new URL(configuredEndpoint).host.toLowerCase() === parsed.host.toLowerCase()}catch{return false}
    }
    return false
}

export function createMcpHandler(messages:MessageCenterAdapter,tokens?:{write:string,read:string},settings?:McpSettings){
    if(!messages)return undefined
    if(!tokens && !settings)settings = new McpSettings()
    if(tokens && !settings){
        if(!tokens.write || !tokens.read || tokens.write.length < 16 || tokens.read.length < 16)throw new Error('MCP tokens must be at least 16 characters')
        if(tokens.write === tokens.read)throw new Error('MCP tokens must differ')
    }
    const hash = (s:string)=>createHash('sha256').update(s).digest()
    const equal = (a:string,b:string)=>Boolean(a && b) && timingSafeEqual(hash(a),hash(b))
    const failures = new Map<string,{count:number,until:number}>()
    return async(req:IncomingMessage,res:ServerResponse)=>{
        const reply = (status:number,error:string)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify({error}))}
        let current
        try{current = settings ? settings.read() : {...tokens,enabled:process.env.MCP_ENABLED !== 'false'}}catch{return reply(503,'mcpUnavailable')}
        if(!current.enabled)return reply(503,'mcpDisabled')
        if(req.headers.origin){
            const allowedOrigin = allowedMcpHost(req.headers.host,current.endpoint)
                && [`http://${req.headers.host}`,`https://${req.headers.host}`].includes(req.headers.origin)
            if(!allowedOrigin)return reply(403,'forbidden')
        }
        const ip = req.socket.remoteAddress || 'unknown',now = Date.now()
        for(const [id,item] of failures)if(item.until < now)failures.delete(id)
        const authMatch = /^Bearer (\S+)$/.exec(req.headers.authorization || '')
        const supplied = authMatch?.[1] || ''
        const readonly = equal(supplied,current.read)
        const valid = readonly || equal(supplied,current.write)
        if(!valid){
            if((failures.get(ip)?.count || 0) >= 20)return reply(429,'rateLimited')
            const entry = failures.get(ip) || {count:0,until:now + 60000};entry.count++
            failures.delete(ip)
            if(failures.size >= 1024)failures.delete(failures.keys().next().value)
            failures.set(ip,entry)
            return reply(401,'unauthorized')
        }
        const url = new URL(req.url,'http://localhost')
        try{
            if(url.pathname === '/mcp/media' && req.method === 'POST'){
                if(readonly)return reply(403,'readOnlyToken')
                if(req.headers['content-type'] !== 'application/octet-stream')return reply(415,'binaryRequired')
                const name = url.searchParams.get('name') || 'attachment.bin'
                if(name.length > 240)return reply(400,'invalidRequest')
                const {path:privatePath,...file} = await messages.upload(name,url.searchParams.get('type') || 'auto',req) as any
                res.writeHead(201,{'Content-Type':'application/json'});res.end(JSON.stringify(file));return
            }
            const binary = url.pathname.match(/^\/mcp\/media\/([a-f0-9-]{36})$/)
            if(binary && req.method === 'GET'){
                const file = await messages.media(binary[1])
                res.writeHead(200,{'Content-Type':'application/octet-stream','Content-Length':file.size,'Content-Disposition':`attachment; filename*=UTF-8''${encodeURIComponent(file.name)}`})
                const stream = fs.createReadStream(file.path);stream.on('error',()=>res.destroy());res.on('close',()=>stream.destroy());stream.pipe(res);return
            }
            if(url.pathname !== '/mcp')return reply(404,'notFound')
            if(req.method !== 'POST')return reply(405,'methodNotAllowed')
            let size = 0
            const chunks:Buffer[] = []
            for await(const chunk of req){
                const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
                size += buf.length
                if(size > 65536){req.resume();return reply(413,'tooLarge')}
                chunks.push(buf)
            }
            let body;try{body = JSON.parse(Buffer.concat(chunks).toString('utf8'))}catch{return reply(400,'invalidJson')}
            const {createWechatMcp, StreamableHTTPServerTransport} = loadMcpRuntime()
            const server = createWechatMcp(messages,readonly)
            const transport = new StreamableHTTPServerTransport({sessionIdGenerator:undefined,enableJsonResponse:true})
            res.on('close',()=>{void server.close().catch(()=>{})})
            await server.connect(transport)
            await transport.handleRequest(req,res,body)
        }catch(e){if(!res.headersSent)reply(e?.status || 500,typeof e?.code === 'string' ? e.code : 'operationFailed');else res.destroy()}
    }
}