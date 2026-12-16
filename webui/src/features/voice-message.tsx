import {useCallback, useEffect, useRef, useState} from 'react'
import {Check, Download, FileText, Pause, Play, RefreshCw, Volume2} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Progress} from '@/components/ui/progress'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {messagesApi, messageError, type ChatMessage, type MediaFile, type TransferProgress} from '@/lib/messages-api'
import {createMediaQueue} from '@/lib/media-queue'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

const scheduleVoice = createMediaQueue()

function formatVoiceDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return '1"'
  const rounded = Math.max(1, Math.round(sec))
  if (rounded < 60) return `${rounded}"`
  const m = Math.floor(rounded / 60)
  const s = rounded % 60
  return `${m}:${String(s).padStart(2, '0')}`
}

export function VoiceMessage({token, message}: {token: string; message: ChatMessage}) {
  const {t} = useI18n()
  const host = useRef<HTMLDivElement>(null)
  const audioRef = useRef<HTMLAudioElement | null>(null)
  const controller = useRef<AbortController | null>(null)
  const info = useRef<MediaFile | null>(null)
  const fileUrlRef = useRef('')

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
  }, [loadAudio, message.details?.durationSec])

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

  const handleDownload = async () => {
    if (!fileUrlRef.current) {
      await loadAudio(false)
    }
    if (!fileUrlRef.current) return
    const link = document.createElement('a')
    link.href = fileUrlRef.current
    link.download = media?.name || `voice-${message.id}.ogg`
    document.body.append(link)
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

  const totalSec = duration > 0 ? duration : 1
  const progressPct = duration > 0 ? Math.min(100, Math.max(0, (currentTime / totalSec) * 100)) : 0
  const canTranscribe = message.details?.canTranscribe !== false

  return (
    <div ref={host} data-slot="voice-message" className="flex min-w-[220px] max-w-full flex-col gap-1.5">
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
          onTimeUpdate={e => setCurrentTime(e.currentTarget.currentTime)}
          onPlay={() => setPlaying(true)}
          onPause={() => setPlaying(false)}
          onEnded={() => {
            setPlaying(false)
            setCurrentTime(0)
          }}
          onError={() => setError(t('浏览器无法播放此语音，请下载后查看。', 'Browser cannot play this voice message. Download it to listen.'))}
        />
      )}

      <div className="flex items-center gap-2.5">
        <button
          type="button"
          onClick={togglePlay}
          disabled={loading}
          aria-label={playing ? t('暂停语音', 'Pause voice') : t('播放语音', 'Play voice')}
          className={cn(
            'flex size-8 shrink-0 items-center justify-center rounded-full transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
            message.direction === 'outgoing'
              ? 'bg-foreground/12 text-foreground hover:bg-foreground/20'
              : 'bg-primary/15 text-primary hover:bg-primary/25',
          )}
        >
          {loading ? <Spinner className="size-4" /> : playing ? <Pause className="size-4 fill-current" /> : <Play className="ml-0.5 size-4 fill-current" />}
        </button>

        <div className="flex min-w-[96px] flex-1 flex-col gap-1">
          <div className="flex items-center gap-2">
            <input
              type="range"
              min={0}
              max={duration > 0 ? duration : 1}
              step={0.1}
              value={Math.min(currentTime, duration > 0 ? duration : 1)}
              disabled={!url || duration <= 0}
              aria-label={t('语音进度', 'Voice progress')}
              onChange={e => {
                const next = Number(e.target.value)
                setCurrentTime(next)
                if (audioRef.current) audioRef.current.currentTime = next
              }}
              className="h-1.5 w-full cursor-pointer accent-primary disabled:cursor-default disabled:opacity-50"
              style={{
                background: `linear-gradient(to right, currentColor ${progressPct}%, transparent ${progressPct}%)`,
              }}
            />
          </div>
          <div className="flex items-center justify-between text-[11px] leading-none text-muted-foreground tabular-nums">
            <span className="inline-flex items-center gap-1">
              <Volume2 className="size-3" />
              {loading
                ? (loadProgress?.percent !== null && loadProgress?.percent !== undefined ? t('加载中 {pct}%', 'Loading {pct}%', {pct: loadProgress.percent}) : t('加载中…', 'Loading…'))
                : playing || currentTime > 0
                  ? `${formatVoiceDuration(currentTime)} / ${formatVoiceDuration(duration)}`
                  : formatVoiceDuration(duration)}
            </span>
          </div>
          {loading && (
            <Progress value={loadProgress?.percent ?? null} indeterminate={!loadProgress} className="h-1" label={t('语音加载进度', 'Voice loading progress')} />
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {canTranscribe && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={transcribing}
              onClick={() => void handleTranscribe()}
              className="h-7 gap-1 px-2 text-xs"
              title={transcript ? (showTranscript ? t('收起转文字', 'Hide transcript') : t('显示转文字', 'Show transcript')) : t('语音转文字', 'Transcribe voice')}
            >
              {transcribing ? <Spinner className="size-3" /> : <FileText className="size-3.5" />}
              <span>{transcribing ? t('识别中', 'Transcribing') : transcript ? (showTranscript ? t('收起', 'Hide') : t('文字', 'Text')) : t('转文字', 'Transcribe')}</span>
            </Button>
          )}
          <Button
            type="button"
            variant="ghost"
            size="icon"
            disabled={loading}
            aria-label={t('下载语音', 'Download voice')}
            title={saved ? t('已开始保存', 'Saving started') : t('下载语音', 'Download voice')}
            onClick={() => void handleDownload()}
            className="size-7"
          >
            {saved ? <Check className="size-3.5 text-success" /> : <Download className="size-3.5" />}
          </Button>
        </div>
      </div>

      {transcript && showTranscript && (
        <div className="mt-0.5 border-t border-border/50 pt-1.5 text-[13.5px] leading-relaxed whitespace-pre-wrap break-words text-foreground/95">
          {transcript}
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
