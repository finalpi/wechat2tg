import {useEffect, useMemo, useState, type ReactNode} from 'react'
import {copyTextToClipboard} from '@/lib/context-menu'
import {
  Check,
  Code2,
  Copy,
  Download,
  ExternalLink,
  FileArchive,
  FileText,
  Folder,
  WrapText,
} from 'lucide-react'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {formatTransferSize} from '@/components/ui/progress'
import {
  getFileBadgeLabel,
  parseOfflineFile,
  type DocxBlock,
  type ParsedOfflinePreview,
} from '@/lib/offline-file-preview'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

interface FilePreviewDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  name: string
  mime?: string
  size?: number
  blob: Blob | null
  url: string
  onDownload: () => void
}

/** Lightweight, zero-dependency, XSS-safe Markdown renderer using React elements. */
function renderInlineMarkdown(line: string): ReactNode[] {
  const nodes: ReactNode[] = []
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\))/g
  let lastIndex = 0
  let match: RegExpExecArray | null
  let key = 0
  while ((match = pattern.exec(line)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(line.slice(lastIndex, match.index))
    }
    const token = match[0]
    if (token.startsWith('`')) {
      nodes.push(
        <code key={key++} className="rounded bg-muted px-1 py-0.5 font-mono text-[0.88em]">
          {token.slice(1, -1)}
        </code>,
      )
    } else if (token.startsWith('**')) {
      nodes.push(<strong key={key++}>{token.slice(2, -2)}</strong>)
    } else if (token.startsWith('*')) {
      nodes.push(<em key={key++}>{token.slice(1, -1)}</em>)
    } else if (match[2] && match[3]) {
      nodes.push(
        <a
          key={key++}
          href={match[3]}
          target="_blank"
          rel="noopener noreferrer"
          className="text-primary underline underline-offset-2"
        >
          {match[2]}
        </a>,
      )
    }
    lastIndex = pattern.lastIndex
  }
  if (lastIndex < line.length) nodes.push(line.slice(lastIndex))
  return nodes
}

function SimpleMarkdownView({text}: {text: string}) {
  const blocks = useMemo(() => {
    const lines = text.replace(/\r\n/g, '\n').split('\n')
    const out: ReactNode[] = []
    let i = 0
    let key = 0
    while (i < lines.length) {
      const line = lines[i]
      if (line.trim().startsWith('```')) {
        const codeLines: string[] = []
        i++
        while (i < lines.length && !lines[i].trim().startsWith('```')) {
          codeLines.push(lines[i])
          i++
        }
        i++
        out.push(
          <pre
            key={key++}
            className="my-2 overflow-x-auto rounded-[8px] border border-border bg-muted/60 p-3 font-mono text-xs leading-relaxed"
          >
            <code>{codeLines.join('\n')}</code>
          </pre>,
        )
        continue
      }
      const heading = /^(#{1,4})\s+(.+)$/.exec(line)
      if (heading) {
        const level = heading[1].length
        const cls =
          level === 1
            ? 'mt-4 mb-2 text-lg font-semibold'
            : level === 2
              ? 'mt-3.5 mb-1.5 text-base font-semibold'
              : 'mt-3 mb-1 text-sm font-semibold'
        out.push(
          <div key={key++} className={cls}>
            {renderInlineMarkdown(heading[2])}
          </div>,
        )
        i++
        continue
      }
      if (/^\s*[-*+]\s+/.test(line)) {
        const items: string[] = []
        while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
          items.push(lines[i].replace(/^\s*[-*+]\s+/, ''))
          i++
        }
        out.push(
          <ul key={key++} className="my-2 list-disc space-y-1 pl-5 text-sm leading-relaxed">
            {items.map((item, idx) => (
              <li key={idx}>{renderInlineMarkdown(item)}</li>
            ))}
          </ul>,
        )
        continue
      }
      if (/^\s*>\s?/.test(line)) {
        const quoteLines: string[] = []
        while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
          quoteLines.push(lines[i].replace(/^\s*>\s?/, ''))
          i++
        }
        out.push(
          <blockquote
            key={key++}
            className="my-2 border-l-2 border-primary/50 pl-3 text-sm text-muted-foreground"
          >
            {quoteLines.map((q, idx) => (
              <p key={idx}>{renderInlineMarkdown(q)}</p>
            ))}
          </blockquote>,
        )
        continue
      }
      if (/^\s*---+\s*$/.test(line)) {
        out.push(<hr key={key++} className="my-3 border-border" />)
        i++
        continue
      }
      if (line.trim() === '') {
        i++
        continue
      }
      const paraLines: string[] = []
      while (
        i < lines.length &&
        lines[i].trim() !== '' &&
        !lines[i].trim().startsWith('```') &&
        !/^(#{1,4})\s+/.test(lines[i]) &&
        !/^\s*[-*+]\s+/.test(lines[i]) &&
        !/^\s*>\s?/.test(lines[i])
      ) {
        paraLines.push(lines[i])
        i++
      }
      out.push(
        <p key={key++} className="my-1.5 text-sm leading-relaxed break-words">
          {renderInlineMarkdown(paraLines.join(' '))}
        </p>,
      )
    }
    return out
  }, [text])

  return <div className="mx-auto max-w-3xl px-1 py-1 text-foreground">{blocks}</div>
}

function DocxBlocksView({blocks}: {blocks: DocxBlock[]}) {
  return (
    <div className="mx-auto max-w-3xl space-y-2.5 px-1 py-1 text-foreground">
      {blocks.map((block, idx) => {
        if (block.type === 'heading') {
          const cls =
            block.level === 1
              ? 'pt-2 text-lg font-semibold'
              : block.level === 2
                ? 'pt-1.5 text-base font-semibold'
                : 'pt-1 text-sm font-semibold'
          return (
            <div key={idx} className={cls}>
              {block.text}
            </div>
          )
        }
        if (block.type === 'table') {
          return (
            <div key={idx} className="overflow-x-auto rounded-[8px] border border-border">
              <table className="w-full border-collapse text-xs">
                <tbody>
                  {block.rows.map((row, rIdx) => (
                    <tr
                      key={rIdx}
                      className={cn(
                        'border-b border-border last:border-b-0',
                        rIdx === 0 && 'bg-muted/60 font-medium',
                      )}
                    >
                      {row.map((cell, cIdx) => (
                        <td
                          key={cIdx}
                          className="border-r border-border px-2.5 py-1.5 align-top whitespace-pre-wrap break-words last:border-r-0"
                        >
                          {cell}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )
        }
        return (
          <p key={idx} className="text-sm leading-relaxed whitespace-pre-wrap break-words">
            {block.text}
          </p>
        )
      })}
    </div>
  )
}

export function FilePreviewDialog({
  open,
  onOpenChange,
  name,
  mime,
  size,
  blob,
  url,
  onDownload,
}: FilePreviewDialogProps) {
  const {t} = useI18n()
  const [parsing, setParsing] = useState(false)
  const [parsed, setParsed] = useState<ParsedOfflinePreview | null>(null)
  const [activeSheet, setActiveSheet] = useState(0)
  const [wordWrap, setWordWrap] = useState(true)
  const [rawMarkdown, setRawMarkdown] = useState(false)
  const [copied, setCopied] = useState(false)
  const [pdfUrl, setPdfUrl] = useState('')

  useEffect(() => {
    if (!open || parsed?.kind !== 'pdf' || !blob) {
      setPdfUrl('')
      return
    }
    // Ensure application/pdf MIME so browsers render inline instead of downloading application/octet-stream blobs.
    if (blob.type === 'application/pdf' && url) {
      setPdfUrl(url)
      return
    }
    const typed = new Blob([blob], {type: 'application/pdf'})
    const nextUrl = URL.createObjectURL(typed)
    setPdfUrl(nextUrl)
    return () => {
      URL.revokeObjectURL(nextUrl)
    }
  }, [open, parsed?.kind, blob, url])

  useEffect(() => {
    if (!open || !blob) return
    let cancelled = false
    setParsing(true)
    setParsed(null)
    setActiveSheet(0)
    setRawMarkdown(false)
    void parseOfflineFile(blob, name, mime)
      .then(result => {
        if (!cancelled) setParsed(result)
      })
      .catch(() => {
        if (!cancelled) {
          setParsed({kind: 'unsupported', reason: t('预览解析失败，请直接下载查看。', 'Failed to parse file. Please download it.')})
        }
      })
      .finally(() => {
        if (!cancelled) setParsing(false)
      })
    return () => {
      cancelled = true
    }
  }, [open, blob, name, mime, t])

  const copyableText = useMemo(() => {
    if (!parsed) return ''
    if (parsed.kind === 'text' || parsed.kind === 'markdown') return parsed.text
    if (parsed.kind === 'docx') return parsed.plainText
    if (parsed.kind === 'pptx') return parsed.plainText
    if (parsed.kind === 'table') {
      const sheet = parsed.sheets[activeSheet]
      return sheet ? sheet.rows.map(r => r.join('\t')).join('\n') : ''
    }
    return ''
  }, [parsed, activeSheet])

  const handleCopy = async () => {
    if (!copyableText) return
    const ok = await copyTextToClipboard(copyableText, '')
    if (!ok) return
    setCopied(true)
    window.setTimeout(() => setCopied(false), 1800)
  }

  const badge = getFileBadgeLabel(name, mime)
  const displaySize = size || blob?.size || 0

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        showCloseButton={true}
        className="flex max-h-[90dvh] w-[min(94vw,64rem)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-[min(94vw,64rem)]"
      >
        <DialogHeader className="flex flex-row items-center gap-2.5 border-b border-border px-4 py-3 pr-11 text-left">
          <span className="inline-flex h-6 shrink-0 items-center rounded-md bg-muted px-2 font-mono text-[11px] font-semibold text-muted-foreground">
            {badge}
          </span>
          <div className="min-w-0 flex-1">
            <DialogTitle className="truncate text-sm font-medium leading-tight" title={name}>
              {name}
            </DialogTitle>
            <DialogDescription className="mt-0.5 flex items-center gap-2 text-xs tabular-nums">
              {displaySize > 0 && <span>{formatTransferSize(displaySize)}</span>}
              {parsed && ('encoding' in parsed) && parsed.encoding && (
                <span>{parsed.encoding}</span>
              )}
              {parsed?.kind === 'zip' && (
                <span>
                  {t('{count} 个条目', '{count} entries', {count: parsed.totalEntries})}
                </span>
              )}
            </DialogDescription>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            {parsed?.kind === 'text' && (
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className={cn('size-8 rounded-full', wordWrap && 'bg-muted')}
                title={wordWrap ? t('取消自动换行', 'Disable word wrap') : t('自动换行', 'Wrap lines')}
                aria-label={t('切换自动换行', 'Toggle word wrap')}
                onClick={() => setWordWrap(v => !v)}
              >
                <WrapText className="size-4" />
              </Button>
            )}
            {parsed?.kind === 'markdown' && (
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className={cn('size-8 rounded-full', rawMarkdown && 'bg-muted')}
                title={rawMarkdown ? t('切换阅读视图', 'Rendered view') : t('查看源码', 'View source')}
                aria-label={t('切换源码视图', 'Toggle raw markdown')}
                onClick={() => setRawMarkdown(v => !v)}
              >
                <Code2 className="size-4" />
              </Button>
            )}
            {copyableText && (
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="size-8 rounded-full"
                title={copied ? t('已复制', 'Copied') : t('复制内容', 'Copy content')}
                aria-label={t('复制内容', 'Copy content')}
                onClick={() => void handleCopy()}
              >
                {copied ? <Check className="size-4 text-success" /> : <Copy className="size-4" />}
              </Button>
            )}
            {parsed?.kind === 'pdf' && (pdfUrl || url) && (
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="size-8 rounded-full"
                title={t('在新标签页打开', 'Open in new tab')}
                aria-label={t('在新标签页打开', 'Open in new tab')}
                onClick={() => window.open(pdfUrl || url, '_blank', 'noopener,noreferrer')}
              >
                <ExternalLink className="size-4" />
              </Button>
            )}
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-8 rounded-full"
              title={t('下载文件', 'Download file')}
              aria-label={t('下载文件', 'Download file')}
              onClick={onDownload}
            >
              <Download className="size-4" />
            </Button>
          </div>
        </DialogHeader>

        <div className="min-h-0 flex-1 overflow-auto bg-background/60 p-4">
          {parsing || !parsed ? (
            <div className="flex h-64 items-center justify-center gap-2 text-sm text-muted-foreground">
              <Spinner className="size-4" />
              <span>{t('正在离线解析文件…', 'Parsing file locally…')}</span>
            </div>
          ) : parsed.kind === 'pdf' ? (
            <div className="flex flex-col gap-2">
              {pdfUrl ? (
                <iframe
                  src={pdfUrl}
                  title={name}
                  className="h-[74dvh] w-full rounded-[8px] border border-border bg-white"
                />
              ) : (
                <div className="flex h-64 items-center justify-center gap-2 text-sm text-muted-foreground">
                  <Spinner className="size-4" />
                  <span>{t('正在加载 PDF…', 'Loading PDF…')}</span>
                </div>
              )}
            </div>
          ) : parsed.kind === 'image' ? (
            <div className="flex items-center justify-center">
              <img src={url} alt={name} className="max-h-[74dvh] max-w-full rounded-[8px] object-contain" />
            </div>
          ) : parsed.kind === 'audio' ? (
            <div className="flex h-44 items-center justify-center">
              <audio src={url} controls className="w-full max-w-md" />
            </div>
          ) : parsed.kind === 'video' ? (
            <div className="flex items-center justify-center">
              <video src={url} controls className="max-h-[74dvh] max-w-full rounded-[8px] bg-black" />
            </div>
          ) : parsed.kind === 'text' ? (
            <div className="flex flex-col gap-2">
              {parsed.truncated && (
                <div className="rounded-[8px] border border-border bg-muted/60 px-3 py-1.5 text-xs text-muted-foreground">
                  {t('文件较大，仅离线展示前 2 MB 内容，完整内容请点击右上角下载。', 'File is large; showing first 2 MB offline. Download for the full file.')}
                </div>
              )}
              <pre
                className={cn(
                  'rounded-[8px] border border-border bg-muted/40 p-3.5 font-mono text-xs leading-relaxed text-foreground',
                  wordWrap ? 'whitespace-pre-wrap break-words' : 'overflow-x-auto whitespace-pre',
                )}
              >
                {parsed.text || t('（空文件）', '(Empty file)')}
              </pre>
            </div>
          ) : parsed.kind === 'markdown' ? (
            <div className="flex flex-col gap-2">
              {parsed.truncated && (
                <div className="rounded-[8px] border border-border bg-muted/60 px-3 py-1.5 text-xs text-muted-foreground">
                  {t('文件较大，仅离线展示前 2 MB 内容。', 'Showing first 2 MB offline.')}
                </div>
              )}
              {rawMarkdown ? (
                <pre className="rounded-[8px] border border-border bg-muted/40 p-3.5 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground">
                  {parsed.text}
                </pre>
              ) : (
                <SimpleMarkdownView text={parsed.text} />
              )}
            </div>
          ) : parsed.kind === 'table' ? (
            <div className="flex flex-col gap-2.5">
              {parsed.sheets.length > 1 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  {parsed.sheets.map((sheet, idx) => (
                    <button
                      key={idx}
                      type="button"
                      onClick={() => setActiveSheet(idx)}
                      className={cn(
                        'rounded-full px-3 py-1 text-xs font-medium transition-colors',
                        idx === activeSheet
                          ? 'bg-primary text-primary-foreground'
                          : 'bg-muted text-muted-foreground hover:text-foreground',
                      )}
                    >
                      {sheet.name}
                    </button>
                  ))}
                </div>
              )}
              {(() => {
                const sheet = parsed.sheets[activeSheet] || parsed.sheets[0]
                if (!sheet || sheet.rows.length === 0) {
                  return (
                    <div className="flex h-48 items-center justify-center text-sm text-muted-foreground">
                      {t('该工作表为空', 'This sheet is empty')}
                    </div>
                  )
                }
                return (
                  <>
                    {(sheet.truncatedRows || sheet.truncatedCols) && (
                      <div className="rounded-[8px] border border-border bg-muted/60 px-3 py-1.5 text-xs text-muted-foreground">
                        {t('表格较大，预览已截断（最多展示 500 行 × 50 列），请下载查看完整数据。', 'Sheet preview capped at 500 rows × 50 columns. Download for full data.')}
                      </div>
                    )}
                    <div className="max-h-[68dvh] overflow-auto rounded-[8px] border border-border">
                      <table className="w-full border-collapse text-xs">
                        <tbody>
                          {sheet.rows.map((row, rIdx) => (
                            <tr
                              key={rIdx}
                              className={cn(
                                'border-b border-border last:border-b-0',
                                rIdx === 0 ? 'sticky top-0 z-10 bg-muted font-medium' : 'hover:bg-muted/40',
                              )}
                            >
                              <td className="w-10 shrink-0 border-r border-border bg-muted/50 px-2 py-1.5 text-right font-mono text-[11px] text-muted-foreground tabular-nums select-none">
                                {rIdx + 1}
                              </td>
                              {row.map((cell, cIdx) => (
                                <td
                                  key={cIdx}
                                  className="max-w-72 border-r border-border px-2.5 py-1.5 align-top whitespace-pre-wrap break-words last:border-r-0"
                                >
                                  {cell}
                                </td>
                              ))}
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </>
                )
              })()}
            </div>
          ) : parsed.kind === 'docx' ? (
            parsed.blocks.length > 0 ? (
              <DocxBlocksView blocks={parsed.blocks} />
            ) : (
              <div className="flex h-48 items-center justify-center text-sm text-muted-foreground">
                {t('未提取到文本内容（文档可能仅包含图片），请下载查看。', 'No text found (document may only contain images). Download to view.')}
              </div>
            )
          ) : parsed.kind === 'pptx' ? (
            <div className="mx-auto flex max-w-3xl flex-col gap-3">
              {parsed.slides.map(slide => (
                <div
                  key={slide.index}
                  className="rounded-[10px] border border-border bg-card p-4 shadow-xs"
                >
                  <div className="mb-1.5 flex items-center gap-2 text-xs font-medium text-muted-foreground">
                    <span className="rounded bg-muted px-1.5 py-0.5 tabular-nums">
                      #{slide.index}
                    </span>
                    {slide.title && (
                      <span className="truncate text-sm font-semibold text-foreground">
                        {slide.title}
                      </span>
                    )}
                  </div>
                  {slide.lines.length > 0 ? (
                    <ul className="space-y-1 pl-4 text-sm leading-relaxed text-foreground/90 list-disc">
                      {slide.lines.map((line, lIdx) => (
                        <li key={lIdx} className="break-words">{line}</li>
                      ))}
                    </ul>
                  ) : !slide.title ? (
                    <p className="text-xs text-muted-foreground">
                      {t('（此页无文字内容）', '(No text on this slide)')}
                    </p>
                  ) : null}
                </div>
              ))}
            </div>
          ) : parsed.kind === 'zip' ? (
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>
                  {t(
                    '共 {count} 个条目，解压总计 {size}',
                    '{count} entries, {size} uncompressed',
                    {
                      count: parsed.totalEntries,
                      size: formatTransferSize(parsed.totalUncompressed),
                    },
                  )}
                </span>
                {parsed.totalEntries > parsed.entries.length && (
                  <span>{t('仅展示前 1000 项', 'Showing first 1000 entries')}</span>
                )}
              </div>
              <div className="divide-y divide-border overflow-hidden rounded-[8px] border border-border bg-card">
                {parsed.entries.map((entry, idx) => (
                  <div key={idx} className="flex items-center gap-2.5 px-3 py-1.5 text-xs">
                    {entry.isDir ? (
                      <Folder className="size-3.5 shrink-0 text-amber-500" />
                    ) : (
                      <FileArchive className="size-3.5 shrink-0 text-muted-foreground" />
                    )}
                    <span className="min-w-0 flex-1 truncate font-mono" title={entry.path}>
                      {entry.path}
                    </span>
                    {!entry.isDir && (
                      <span className="shrink-0 text-muted-foreground tabular-nums">
                        {formatTransferSize(entry.size)}
                      </span>
                    )}
                  </div>
                ))}
              </div>
            </div>
          ) : (
            <div className="flex h-56 flex-col items-center justify-center gap-3 text-center">
              <FileText className="size-10 text-muted-foreground/60" />
              <p className="max-w-sm text-sm text-muted-foreground">{parsed.reason}</p>
              <Button type="button" size="sm" onClick={onDownload}>
                <Download className="mr-1.5 size-4" />
                {t('下载文件', 'Download file')}
              </Button>
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
