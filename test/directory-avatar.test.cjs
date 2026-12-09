/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')
const {once} = require('node:events')
const sharp = require('sharp')
const {Telegram} = require('telegraf')
const {renderDirectoryAvatar,renderDirectoryProfileBanner,createDirectoryAvatar,DETAIL_AVATAR_SIZE,DETAIL_BANNER_WIDTH,DETAIL_BANNER_HEIGHT} = require('../dist/util/DirectoryAvatar')
const {replyDirectoryDetail} = require('../dist/util/DirectoryPageDelivery')

const redAvatar = ()=>sharp({create:{width:96,height:96,channels:4,background:'#ff0000'}}).png().toBuffer()

test('profile portrait is a clean square JPEG without white-corner circular cutout', async () => {
  const image = await renderDirectoryAvatar(await redAvatar())
  const {data,info} = await sharp(image).ensureAlpha().raw().toBuffer({resolveWithObject:true})
  assert.equal(info.width,DETAIL_AVATAR_SIZE)
  assert.equal(info.height,DETAIL_AVATAR_SIZE)
  const pixel = (x,y)=>Array.from(data.subarray((y * info.width + x) * 4,(y * info.width + x) * 4 + 4))
  // Corners and center are all filled with the portrait (no white circle matte).
  const center = Math.floor(DETAIL_AVATAR_SIZE / 2)
  for(const [x,y] of [[0,0],[DETAIL_AVATAR_SIZE - 1,0],[0,DETAIL_AVATAR_SIZE - 1],[DETAIL_AVATAR_SIZE - 1,DETAIL_AVATAR_SIZE - 1],[center,center]]){
    const [r,g,b] = pixel(x,y)
    assert(r > 230 && g < 30 && b < 30, `expected red portrait pixel at (${x},${y}), got (${r},${g},${b})`)
  }
})

test('profile renderer rejects invalid or oversized images and non-allowlisted avatar sources', async () => {
  await assert.rejects(renderDirectoryAvatar(Buffer.from('not an image')))
  const oversized = await sharp({create:{width:2001,height:2000,channels:3,background:'red'}}).png().toBuffer()
  await assert.rejects(renderDirectoryAvatar(oversized),/pixel limit/i)
  await assert.rejects(renderDirectoryProfileBanner(Buffer.from('not an image')))
  await assert.rejects(createDirectoryAvatar('http://127.0.0.1/private'),error=>error.code === 'avatarUnavailable')
})

test('rich profile header banner renders 3:1 (720x240) harmonized circular avatar banner', async () => {
  const banner = await renderDirectoryProfileBanner(await redAvatar())
  const {data,info} = await sharp(banner).ensureAlpha().raw().toBuffer({resolveWithObject:true})
  assert.equal(info.width,DETAIL_BANNER_WIDTH)
  assert.equal(info.height,DETAIL_BANNER_HEIGHT)
  const pixel = (x,y)=>Array.from(data.subarray((y * info.width + x) * 4,(y * info.width + x) * 4 + 4))
  // Center is the sharp red portrait; corners are softened/lightened backdrop.
  const [cr,cg,cb] = pixel(Math.floor(DETAIL_BANNER_WIDTH / 2),Math.floor(DETAIL_BANNER_HEIGHT / 2))
  assert(cr > 210 && cg < 50 && cb < 50, `expected red portrait center, got (${cr},${cg},${cb})`)
  const [br,bg,bb] = pixel(10,10)
  assert(br > 180 && bg > 120 && bb > 120, `expected lightened pastel backdrop at corner, got (${br},${bg},${bb})`)
})

test('actual Telegraf sends contact detail card via sendPhoto with HTML caption and inline keyboard', {timeout:10000}, async t => {
  const requests = []
  const server = http.createServer(async(req,res)=>{
    const parts = []
    for await(const part of req)parts.push(part)
    requests.push({url:req.url,headers:req.headers,body:Buffer.concat(parts)})
    res.writeHead(200,{'Content-Type':'application/json'})
    res.end(JSON.stringify({ok:true,result:{message_id:9}}))
  })
  server.listen(0,'127.0.0.1');await once(server,'listening')
  t.after(async()=>{server.closeAllConnections();await new Promise(resolve=>server.close(resolve))})
  const telegram = new Telegram('123:synthetic',{apiRoot:`http://127.0.0.1:${server.address().port}`})
  const controller = new AbortController()
  const timer = setTimeout(()=>controller.abort(),5000)
  t.after(()=>{clearTimeout(timer);controller.abort()})
  const callApi = telegram.callApi.bind(telegram)
  telegram.callApi = (method,payload)=>callApi(method,payload,{signal:controller.signal})
  const image = await renderDirectoryAvatar(await redAvatar())
  const ctx = {telegram,chat:{id:-100},callbackQuery:{message:{message_id:1,chat:{id:-100},message_thread_id:77,rich_message:{blocks:[]}}},reply:async()=>{throw Error('unexpected fallback')}}
  const markup = {inline_keyboard:[[{text:'返回列表',callback_data:'back'}]]}
  assert.equal(await replyDirectoryDetail(ctx,{html:'<b>小王</b>\n\n微信 ID：<code>wx_1</code>',plain:'小王\n\n微信 ID：wx_1'},markup,image),true)
  assert.equal(requests.length,2)
  const request = requests[0],body = request.body.toString('utf8')
  assert(request.url.endsWith('/sendPhoto'))
  assert(requests[1].url.endsWith('/deleteMessage'))
  assert.match(request.headers['content-type'],/^multipart\/form-data; boundary=/)
  assert.match(body,/name="parse_mode"\r\n\r\nHTML\r\n/)
  assert.match(body,/name="caption"\r\n\r\n<b>小王<\/b>\n\n微信 ID：<code>wx_1<\/code>\r\n/)
  assert.match(body,/name="photo"; filename="profile-avatar\.jpg"/)
  assert(request.body.includes(image))
  assert.match(body,/name="message_thread_id"\r\n\r\n77\r\n/)
  assert.match(body,/返回列表/)
})