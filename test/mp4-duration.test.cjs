/* eslint-disable @typescript-eslint/no-var-requires -- CommonJS test entry point. */
const {test} = require('node:test'), assert = require('node:assert/strict')
const {mp4Duration} = require('../dist/util/Mp4Duration')

function atom(type,data = Buffer.alloc(0),wide = false){
  const h = Buffer.alloc(wide ? 16 : 8),size = h.length + data.length
  h.writeUInt32BE(wide ? 1 : size);h.write(type,4,4,'ascii');if(wide)h.writeBigUInt64BE(BigInt(size),8)
  return Buffer.concat([h,data])
}
function mvhd(v,ticks,scale){
  const data = Buffer.alloc(v ? 112 : 100),offset = v ? 20 : 12
  data[0] = v;data.writeUInt32BE(scale,offset)
  if(v)data.writeBigUInt64BE(ticks,offset + 4);else data.writeUInt32BE(Number(ticks),offset + 4)
  return atom('mvhd',data)
}
const ftyp = atom('ftyp',Buffer.from('isom0000'))
const movie = (...children)=>Buffer.concat([ftyp,atom('mdat',Buffer.alloc(32)),atom('moov',Buffer.concat(children),true)])

test('MP4 duration: skips media payload and handles 32/64-bit headers and fractional seconds',()=>{
  assert.equal(mp4Duration(movie(mvhd(0,1750n,1000))),1.75)
  assert.equal(mp4Duration(movie(mvhd(1,4800000000n,48000))),100000)
})
test('MP4 duration: declines fragmented, unknown or malformed inputs so FFmpeg can probe',()=>{
  const header = mvhd(0,1000n,1000)
  for(const bytes of [Buffer.alloc(0),ftyp,movie(header,atom('mvex')),movie(mvhd(0,1n,0)),movie(mvhd(0,0xffffffffn,1)),
    movie(header,header),movie(atom('mvhd',Buffer.alloc(7))),movie(mvhd(1,0xffffffffffffffffn,1)),movie(header).subarray(0,-1),
    Buffer.concat([ftyp,Buffer.from('000000026d6f6f76','hex')])])assert.equal(mp4Duration(bytes),undefined)
})