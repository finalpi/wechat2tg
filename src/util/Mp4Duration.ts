// Read the movie header from an already buffered upload. Never scan inside media data.
// Fragmented movies and unfamiliar headers fall back to the normal FFmpeg probe.
export function mp4Duration(bytes: Buffer): number | undefined {
    if(bytes.length < 8 || bytes.toString('latin1',4,8) !== 'ftyp')return
    let budget = 1024
    function box(start:number,end:number) {
        if(--budget < 0 || end - start < 8)return
        let header = 8, size = bytes.readUInt32BE(start)
        if(size === 1){
            if(end - start < 16)return
            const wide = bytes.readBigUInt64BE(start + 8)
            if(wide > BigInt(end - start))return
            header = 16;size = Number(wide)
        }else if(size === 0)size = end - start
        if(size < header || size > end - start)return
        return {type:bytes.toString('latin1',start + 4,start + 8),data:start + header,end:start + size}
    }
    for(let pos = 0;pos < bytes.length;){
        const top = box(pos,bytes.length)
        if(!top)return
        pos = top.end
        if(top.type !== 'moov')continue
        let result:number|undefined
        for(let child = top.data;child < top.end;){
            const atom = box(child,top.end)
            if(!atom || atom.type === 'mvex')return
            child = atom.end
            if(atom.type !== 'mvhd')continue
            const v = bytes[atom.data]
            if(result !== undefined || (v !== 0 && v !== 1) || atom.end - atom.data < (v === 1 ? 112 : 100))return
            const offset = atom.data + (v === 1 ? 20 : 12),scale = bytes.readUInt32BE(offset)
            const ticks = v === 1 ? bytes.readBigUInt64BE(offset + 4) : BigInt(bytes.readUInt32BE(offset + 4))
            if(!scale || !ticks || ticks > BigInt(Number.MAX_SAFE_INTEGER) || (v === 0 && ticks === 0xffffffffn))return
            result = Number(ticks) / scale
        }
        return result
    }
}