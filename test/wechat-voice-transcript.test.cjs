/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')
const {axiosInstance} = require('wx2tg-puppet/dist/utils/axiosInstance')
const {transcribeWechatVoice,transcriptProvider} = require('../dist/service/WechatVoiceTranscript')
const ok = Data=>({Code:0,Success:true,Data})
const pending = ok({Status:'pending',RetryAfterSeconds:7,Text:'not final'})

test('protocol receives only the same exact locator on submit and pending poll', async t=>{
  const bodies = [],delays = []
  const server = http.createServer(async(req,res)=>{
    const chunks = [];for await(const chunk of req)chunks.push(chunk)
    bodies.push([req.method,req.url,req.headers['content-type'],Buffer.concat(chunks).toString()])
    res.setHeader('Content-Type','application/json')
    res.end(JSON.stringify(bodies.length === 1 ? pending : ok({Status:'done',Text:'测试语音'})))
  })
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
  const {baseURL,proxy} = axiosInstance.defaults
  axiosInstance.defaults.baseURL = `http://127.0.0.1:${server.address().port}/api`;axiosInstance.defaults.proxy = false
  t.after(async()=>{axiosInstance.defaults.baseURL = baseURL;axiosInstance.defaults.proxy = proxy;await new Promise(resolve=>server.close(resolve))})
  const text = await transcribeWechatVoice('self','room@chatroom','9223372036854775807',()=>true,undefined,async ms=>delays.push(ms))
  assert.equal(text,'测试语音');assert.deepEqual(delays,[7000]);assert.equal(bodies.length,2)
  assert.deepEqual(bodies[0],['POST','/api/Tools/VoiceToText','application/json','{"Wxid":"self","Talker":"room@chatroom","NewMsgID":9223372036854775807}'])
  assert.deepEqual(bodies[1],bodies[0])
})

test('invalid locators do not submit; rejected, malformed, and unconfirmed responses do not poll', async()=>{
  for(const id of [0,Number.MAX_SAFE_INTEGER + 1,'9223372036854775808','1e6','-1','01']){
    await assert.rejects(transcribeWechatVoice('self','friend',id,()=>true,()=>assert.fail('unexpected post')),/invalidVoiceLocator/)
  }
  for(const result of [null,{Code:-8,Success:false},ok({Status:'done',Text:' '}),ok({Status:'pending',RetryAfterSeconds:-1}),ok({Status:'other'})]){
    let posts = 0
    await assert.rejects(transcribeWechatVoice('self','friend','1',()=>true,async()=>{posts++;return result},()=>assert.fail('unexpected wait')))
    assert.equal(posts,1)
  }
})

test('polling has a finite budget and stops if the active account changes', async()=>{
  for(const switchAccount of [true,false]){
    let posts = 0,active = true
    await assert.rejects(transcribeWechatVoice('self','friend','1',()=>active,async()=>{posts++;return pending},async()=>{active = !switchAccount}),/voiceTranscriptionStopped/)
    assert.equal(posts,switchAccount ? 1 : 12)
  }
})

test('auto preserves configured Tencent ASR while explicit wechat never selects it',()=>{
  assert.equal(transcriptProvider('auto',true),'tencent');assert.equal(transcriptProvider('auto',false),'wechat')
  assert.equal(transcriptProvider('wechat',true),'wechat');assert.equal(transcriptProvider('tencent',false),undefined)
  assert.equal(transcriptProvider('unrecognized',true),undefined)
})