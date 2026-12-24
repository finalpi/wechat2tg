import {useCallback, useEffect, useMemo, useRef, useState} from 'react'
import {Check, Copy, Download, FileText, Pause, Play, RefreshCw} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {messagesApi, messageError, type ChatMessage, type MediaFile, type TransferProgress} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {copyTextToClipboard, useContextMenuContributor, type ContextMenuItemSpec} from '@/lib/context-menu'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const scheduleVoice = createMediaQueue()
const WAVE_BAR_COUNT = 24

function formatVoiceDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return '1"'
  const rounded = Math.max(1, Math.round(sec))
  if (rounded < 60) return `${rounded}"`
  const m = Math.floor(rounded / 60)
  const s = rounded % 60
  return `${m}:${String(s).padStart(2, '0')}`
}

/** Deterministic natural speech-cadence fallback peaks seeded by message ID. */
function buildFallbackPeaks(seed: number, count = WAVE_BAR_COUNT): number[] {
  let state = (Math.abs(seed) ^ 0x9e3779b9) >>> 0
  if (state === 0) state = 1337
  const peaks: number[] = []
  for (let i = 0; i < count; i++) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0
    const rnd = (state >>> 8) / 0x00ffffff
    const t = i / Math.max(1, count - 1)
    // Gentle phrase envelope so ends taper naturally like real speech
    const envelope = 0.42 + 0.58 * Math.sin(Math.PI * t)
    const ripple = 0.72 + 0.28 * Math.sin(t * Math.PI * 5 + (seed % 7))
    const raw = (0.3 + rnd * 0.7) * envelope * ripple
    peaks.push(Math.max(0.28, Math.min(1, raw)))
  }
  return peaks
}

/** Extracts normalized RMS/peak waveform bars from an audio Blob via Web Audio API. */
async function decodeAudioPeaks(blob: Blob, count = WAVE_BAR_COUNT): Promise<number[] | null> {
  if (typeof window === 'undefined') return null
  const AudioCtx = window.AudioContext || (window as unknown as {webkitAudioContext?: typeof AudioContext}).webkitAudioContext
  if (!AudioCtx) return null
  let ctx: AudioContext | null = null
  try {
    const buf = await blob.arrayBuffer()
    ctx = new AudioCtx()
    const audioBuf = await ctx.decodeAudioData(buf.slice(0))
    const data = audioBuf.getChannelData(0)
    if (!data.length) return null
    const blockSize = Math.max(1, Math.floor(data.length / count))
    const raw: number[] = []
    let maxVal = 0
    for (let i = 0; i < count; i++) {
      const start = i * blockSize
      const end = i === count - 1 ? data.length : Math.min(data.length, start + blockSize)
      let sumSq = 0
      for (let j = start; j < end; j++) {
        const s = data[j]
        sumSq += s * s
      }
      const rms = Math.sqrt(sumSq / Math.max(1, end - start))
      raw.push(rms)
      if (rms > maxVal) maxVal = rms
    }
    if (maxVal <= 1e-4) return null
    return raw.map(v => Math.max(0.28, Math.min(1, 0.24 + 0.76 * Math.pow(v / maxVal, 0.65))))
  } catch {
    return null
  } finally {
    if (ctx) void ctx.close().catch(() => undefined)
  }
}

export function VoiceMessage({token, message}: {token: string; message: ChatMessage}) {
  const {t} = useI18n()
  const host = useRef<HTMLDivElement>(null)
  const waveRef = useRef<HTMLDivElement>(null)
  const audioRef = useRef<HTMLAudioElement | null>(null)
  const controller = useRef<AbortController | null>(null)
  const info = useRef<MediaFile | null>(null)
  const fileUrlRef = useRef('')
  const scrubbingRef = useRef(false)

  const [media, setMedia] = useState<MediaFile | null>(null)
  const [url, setUrl] = useState('')
  const [loading, setLoading] = useState(false)
  const [loadProgress, setLoadProgress] = useState<TransferProgress | null>(null)
  const [saved, setSaved] = useState(false)
  const savedTimer = useRef<number | null>(null)
  const [error, setError] = useState('')
  const [playing, setPlaying] = useState(false)
  const [currentTime, setCurrentTime] = useState(0)
  const [duration, setDuration] = useState<number>(message.details?.durationSec || 0)

  const fallbackPeaks = useMemo(() => buildFallbackPeaks(message.id), [message.id])
  const [peaks, setPeaks] = useState<number[]>(fallbackPeaks)

  const initialTranscript = message.details?.transcriptText?.trim()
    || (message.body && !/^\[(?:voice|语音|语音消息)\]$/i.test(message.body.trim()) && !message.body.trim().startsWith('<')
      ? message.body.trim()
      : '')
  const [transcript, setTranscript] = useState(initialTranscript)
  const [showTranscript, setShowTranscript] = useState(Boolean(initialTranscript))
  const [transcribing, setTranscribing] = useState(false)
  const [transcribeError, setTranscribeError] = useState('')

  useEffect(() => {
    if (initialTranscript && initialTranscript !== transcript) {
      setTranscript(initialTranscript)
      setShowTranscript(true)
    }
  }, [initialTranscript, transcript])

  // Smooth 60fps progress updates while playing so the waveform fill glides cleanly
  useEffect(() => {
    if (!playing) return
    let rafId = 0
    const tick = () => {
      const audio = audioRef.current
      if (audio && !scrubbingRef.current) {
        setCurrentTime(audio.currentTime)
      }
      rafId = requestAnimationFrame(tick)
    }
    rafId = requestAnimationFrame(tick)
    return () => cancelAnimationFrame(rafId)
  }, [playing])

  const loadAudio = useCallback(async (autoPlay = false) => {
    if (fileUrlRef.current) {
      if (autoPlay && audioRef.current) {
        void audioRef.current.play().catch(() => undefined)
      }
      return
    }
    if (controller.current) return
    const request = new AbortController()
    controller.current = request
    setLoading(true)
    setLoadProgress(null)
    setError('')
    try {
      await scheduleVoice(async () => {
        if (request.signal.aborted) return
        const file = info.current || await messagesApi.media(token, message.id, request.signal)
        if (request.signal.aborted) return
        info.current = file
        setMedia(file)
        setLoadProgress({loaded: 0, total: file.size || null, percent: file.size ? 0 : null})
        const blob = await messagesApi.blob(token, `/api/media/${encodeURIComponent(file.id)}`, request.signal, {
          totalHint: file.size,
          onProgress: p => {
            if (!request.signal.aborted) setLoadProgress(p)
          },
        })
        if (request.signal.aborted) return
        const objectUrl = URL.createObjectURL(blob)
        fileUrlRef.current = objectUrl
        setUrl(objectUrl)
        // Decode real acoustic waveform asynchronously without delaying playback
        void decodeAudioPeaks(blob).then(decoded => {
          if (decoded && !request.signal.aborted) setPeaks(decoded)
        })
      }, request.signal)
      if (autoPlay && !request.signal.aborted) {
        setTimeout(() => {
          void audioRef.current?.play().catch(() => undefined)
        }, 30)
      }
    } catch (e) {
      if (!request.signal.aborted) {
        setError(messageError(e))
      }
    } finally {
      if (controller.current === request) {
        controller.current = null
        setLoading(false)
        setLoadProgress(null)
      }
    }
  }, [token, message.id])

  useEffect(() => {
    info.current = null
    setMedia(null)
    setUrl('')
    setPlaying(false)
    setCurrentTime(0)
    setError('')
    setLoading(false)
    setDuration(message.details?.durationSec || 0)
    setPeaks(fallbackPeaks)

    let observer: IntersectionObserver | undefined
    if (host.current) {
      if (!('IntersectionObserver' in window)) {
        void loadAudio(false)
      } else {
        observer = new IntersectionObserver(entries => {
          if (entries.some(entry => entry.isIntersecting)) {
            observer?.disconnect()
            void loadAudio(false)
          }
        }, {rootMargin: '160px'})
        observer.observe(host.current)
      }
    }
    return () => {
      observer?.disconnect()
      controller.current?.abort()
      controller.current = null
      if (savedTimer.current !== null) {
        window.clearTimeout(savedTimer.current)
        savedTimer.current = null
      }
      if (fileUrlRef.current) {
        URL.revokeObjectURL(fileUrlRef.current)
        fileUrlRef.current = ''
      }
    }
  }, [loadAudio, message.details?.durationSec, fallbackPeaks])

  const togglePlay = () => {
    const audio = audioRef.current
    if (!url || !audio) {
      void loadAudio(true)
      return
    }
    if (playing) {
      audio.pause()
    } else {
      void audio.play().catch(() => setError(t('浏览器无法播放此语音，请下载后查看。', 'Browser cannot play this voice message. Download it to listen.')))
    }
  }

  const seekByClientX = (clientX: number) => {
    const el = waveRef.current
    if (!el || !url || duration <= 0) return
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return
    const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width))
    const next = ratio * duration
    setCurrentTime(next)
    if (audioRef.current) audioRef.current.currentTime = next
  }

  const handleDownload = async () => {
    if (!fileUrlRef.current) {
      await loadAudio(false)
    }
    if (!fileUrlRef.current) return
    const link = document.createElement('a')
    link.href = fileUrlRef.current
    link.download = media?.name || `voice-${message.id}.ogg`
    document.body.appendChild(link)
    link.click()
    link.remove()
    if (savedTimer.current !== null) window.clearTimeout(savedTimer.current)
    setSaved(true)
    savedTimer.current = window.setTimeout(() => {
      savedTimer.current = null
      setSaved(false)
    }, 2500)
  }

  const handleTranscribe = async () => {
    if (transcript) {
      setShowTranscript(prev => !prev)
      return
    }
    if (transcribing) return
    setTranscribing(true)
    setTranscribeError('')
    try {
      const res = await messagesApi.transcribe(token, message.id)
      const text = (res.text || '').trim()
      if (text) {
        setTranscript(text)
        setShowTranscript(true)
      } else {
        setTranscribeError(t('未识别出文字内容。', 'No speech recognized.'))
      }
    } catch (e) {
      setTranscribeError(messageError(e))
    } finally {
      setTranscribing(false)
    }
  }

  const outgoing = message.direction === 'outgoing'
  const totalSec = duration > 0 ? duration : 1
  const progressRatio = duration > 0 ? Math.min(1, Math.max(0, currentTime / totalSec)) : 0
  const progressPct = progressRatio * 100
  const canTranscribe = message.details?.canTranscribe !== false
  const durationLabel = loading
    ? (loadProgress?.percent !== null && loadProgress?.percent !== undefined ? `${loadProgress.percent}%` : '…')
    : playing || currentTime > 0
      ? formatVoiceDuration(currentTime)
      : formatVoiceDuration(duration)

  useContextMenuContributor(host, () => {
    const items: ContextMenuItemSpec[] = [
      {
        id: 'voice-play',
        icon: playing ? <Pause className="size-4" /> : <Play className="size-4" />,
        label: playing ? t('暂停语音', 'Pause voice') : t('播放语音', 'Play voice'),
        disabled: loading,
        onSelect: togglePlay,
      },
    ]
    if (canTranscribe) {
      items.push({
        id: 'voice-transcribe',
        icon: <FileText className="size-4" />,
        label: transcribing
          ? t('正在转文字…', 'Transcribing…')
          : transcript
            ? (showTranscript ? t('收起转文字', 'Hide transcript') : t('显示转文字', 'Show transcript'))
            : t('语音转文字', 'Transcribe voice'),
        disabled: transcribing,
        onSelect: () => void handleTranscribe(),
      })
    }
    if (transcript && showTranscript) {
      items.push({
        id: 'voice-copy-transcript',
        icon: <Copy className="size-4" />,
        label: t('复制转文字内容', 'Copy transcript'),
        onSelect: () => void copyTextToClipboard(transcript),
      })
    }
    items.push({
      id: 'voice-download',
      icon: saved ? <Check className="size-4 text-success" /> : <Download className="size-4" />,
      label: saved ? t('已开始保存', 'Saving started') : t('下载语音', 'Download voice'),
      disabled: loading,
      onSelect: () => void handleDownload(),
    })
    return {id: 'voice-media', items}
  })

  return (
    <div ref={host} data-slot="voice-message" className="flex min-w-[230px] max-w-full flex-col gap-1.5 py-0.5">
      {url && (
        <audio
          ref={audioRef}
          src={url}
          preload="metadata"
          className="hidden"
          onLoadedMetadata={e => {
            const d = e.currentTarget.duration
            if (Number.isFinite(d) && d > 0) setDuration(d)
          }}
          onTimeUpdate={e => {
            if (!scrubbingRef.current) setCurrentTime(e.currentTarget.currentTime)
          }}
          onPlay={() => setPlaying(true)}
          onPause={() => setPlaying(false)}
          onEnded={() => {
            setPlaying(false)
            setCurrentTime(0)
          }}
          onError={() => setError(t('浏览器无法播放此语音，请下载后查看。', 'Browser cannot play this voice message. Download it to listen.'))}
        />
      )}

      {/* Single vertically-centered horizontal row: Play + Crisp Waveform + Duration + Icon-only Actions */}
      <div className="flex items-center justify-center gap-2.5">
        <button
          type="button"
          onClick={togglePlay}
          disabled={loading}
          aria-label={playing ? t('暂停语音', 'Pause voice') : t('播放语音', 'Play voice')}
          style={outgoing ? {backgroundColor: 'color-mix(in oklch, currentColor 18%, transparent)'} : undefined}
          className={cn(
            'flex size-9 shrink-0 cursor-pointer items-center justify-center rounded-full shadow-xs transition-all active:scale-95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60',
            outgoing
              ? 'text-current hover:opacity-85'
              : 'bg-primary text-primary-foreground hover:opacity-90',
          )}
        >
          {loading ? (
            <Spinner className="size-4" />
          ) : playing ? (
            <Pause className="size-4 fill-current" />
          ) : (
            <Play className="ml-0.5 size-4 fill-current" />
          )}
        </button>

        {/* Interactive symmetrical acoustic waveform (clearly visible even before playback) */}
        <div
          ref={waveRef}
          role="slider"
          tabIndex={url && duration > 0 ? 0 : -1}
          aria-label={t('语音波形进度', 'Voice waveform progress')}
          aria-valuemin={0}
          aria-valuemax={Math.round(totalSec)}
          aria-valuenow={Math.round(currentTime)}
          aria-disabled={!url || duration <= 0}
          onPointerDown={e => {
            if (!url || duration <= 0) {
              void loadAudio(true)
              return
            }
            e.currentTarget.setPointerCapture(e.pointerId)
            scrubbingRef.current = true
            seekByClientX(e.clientX)
          }}
          onPointerMove={e => {
            if (!scrubbingRef.current) return
            seekByClientX(e.clientX)
          }}
          onPointerUp={e => {
            if (!scrubbingRef.current) return
            scrubbingRef.current = false
            if (e.currentTarget.hasPointerCapture(e.pointerId)) {
              e.currentTarget.releasePointerCapture(e.pointerId)
            }
          }}
          onPointerCancel={() => {
            scrubbingRef.current = false
          }}
          onKeyDown={e => {
            if (!url || duration <= 0 || !audioRef.current) return
            if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
              e.preventDefault()
              const next = Math.min(duration, currentTime + 2)
              setCurrentTime(next)
              audioRef.current.currentTime = next
            } else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
              e.preventDefault()
              const next = Math.max(0, currentTime - 2)
              setCurrentTime(next)
              audioRef.current.currentTime = next
            }
          }}
          className={cn(
            'relative flex h-7 min-w-[116px] flex-1 select-none items-center rounded-[6px] touch-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
            url && duration > 0 ? 'cursor-pointer' : 'cursor-pointer',
          )}
        >
          {/* Base (unplayed) waveform layer — clearly visible even before playback */}
          <div className="flex h-full w-full items-center justify-between gap-[3px]">
            {peaks.map((amp, i) => (
              <span
                key={i}
                aria-hidden="true"
                className={cn(
                  'w-[3px] shrink-0 rounded-full opacity-40 transition-[height] duration-200',
                  outgoing ? 'bg-current' : 'bg-primary',
                )}
                style={{height: `${Math.round(amp * 26)}px`}}
              />
            ))}
          </div>

          {/* Played progress waveform layer clipped smoothly at exact percentage */}
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-0 flex h-full w-full items-center justify-between gap-[3px]"
            style={{clipPath: `inset(0 ${Math.max(0, 100 - progressPct)}% 0 0)`}}
          >
            {peaks.map((amp, i) => (
              <span
                key={i}
                className={cn(
                  'w-[3px] shrink-0 rounded-full',
                  outgoing ? 'bg-current' : 'bg-primary',
                )}
                style={{height: `${Math.round(amp * 26)}px`}}
              />
            ))}
          </div>
        </div>

        <span
          className={cn(
            'shrink-0 pr-0.5 text-[12px] leading-none font-medium tabular-nums select-none',
            outgoing ? 'text-[color:var(--cf-bubble-out-meta)]' : 'text-[color:var(--cf-bubble-in-meta)]',
          )}
        >
          {durationLabel}
        </span>
      </div>

      {transcript && (
        <div className="wx-collapse" data-open={showTranscript ? 'true' : 'false'}>
          <div className="wx-collapse-inner">
            <div className="mt-0.5 border-t border-current/20 pt-1.5 text-[13.5px] leading-relaxed whitespace-pre-wrap break-words">
              {transcript}
            </div>
          </div>
        </div>
      )}

      {transcribeError && (
        <div className="mt-0.5 flex flex-wrap items-center gap-1.5 border-t border-destructive/25 pt-1.5 text-xs text-destructive">
          <span>{transcribeError}</span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={transcribing}
            onClick={() => void handleTranscribe()}
            className="h-6 px-1.5 text-xs"
          >
            <RefreshCw className="mr-1 size-3" />{t('重试', 'Retry')}
          </Button>
        </div>
      )}

      {error && (
        <Alert variant="destructive" className="mt-1 py-2">
          <AlertDescription className="flex flex-wrap items-center gap-2 text-xs">
            <span>{error}</span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={loading}
              onClick={() => {
                if (fileUrlRef.current) {
                  URL.revokeObjectURL(fileUrlRef.current)
                  fileUrlRef.current = ''
                  setUrl('')
                }
                void loadAudio(false)
              }}
              className="h-6 px-1.5 text-xs"
            >
              <RefreshCw className="mr-1 size-3" />{t('重试', 'Retry')}
            </Button>
          </AlertDescription>
        </Alert>
      )}
    </div>
  )
}
