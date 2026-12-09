// Unzoned WeChat source times are wall-clock values. Only convert actual instants.
const clockOptions:Intl.DateTimeFormatOptions = {year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hourCycle:'h23'}
const clock = (()=>{
    try{return new Intl.DateTimeFormat('sv-SE',{...clockOptions,timeZone:process.env.TZ || 'Asia/Shanghai'})}
    catch{return new Intl.DateTimeFormat('sv-SE',{...clockOptions,timeZone:'Asia/Shanghai'})}
})()
export function recordTime(...candidates:unknown[]):{day:string;time:string;unix?:number} {
    for(const value of candidates){
        const raw = String(value ?? '').trim().replace(/&#(?:x0*20|0*32);/gi,' ')
        let stamp:number
        if(/^\d{10}(?:\d{3})?$/.test(raw))stamp = Number(raw) * (raw.length === 10 ? 1000 : 1)
        else if(/^\d{4}-\d\d-\d\dT\d\d:\d\d.*(?:Z|[+-]\d\d:\d\d)$/i.test(raw))stamp = Date.parse(raw)
        else {
            const m = /^(\d{4})[-/年](\d{1,2})[-/月](\d{1,2})日?(?:[T\s]+(\d{1,2}):(\d{2})(?::\d{2}(?:\.\d+)?)?)?$/.exec(raw)
            if(m && +m[2] >= 1 && +m[2] <= 12 && +m[3] >= 1 && +m[3] <= new Date(Date.UTC(+m[1],+m[2],0)).getUTCDate() && (!m[4] || (+m[4] < 24 && +m[5] < 60)))return {
                day:`${m[1]}/${m[2].padStart(2,'0')}/${m[3].padStart(2,'0')}`,time:m[4] ? `${m[4].padStart(2,'0')}:${m[5]}` : '',
            }
            continue
        }
        if(Number.isFinite(stamp)){
            const [day,time] = clock.format(stamp).split(' ')
            const unix = Math.floor(stamp / 1000)
            return {day:day.replaceAll('-','/'),time,...(unix > 0 ? {unix} : {})}
        }
    }
    return {day:'',time:''}
}