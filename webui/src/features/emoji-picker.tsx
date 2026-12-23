import {useState} from 'react'
import {Search, X} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {wechatEmoji} from '@/lib/wechat-emoji'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function EmojiPicker({
  onPick,
  onClose,
  align = 'left',
}: {
  onPick: (text: string) => void
  onClose: () => void
  align?: 'left' | 'right'
}) {
  const {t} = useI18n()
  const [query, setQuery] = useState('')
  const filtered = wechatEmoji.filter(emoji =>
    emoji.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  )
  return (
    <section
      aria-label={t('微信表情选择器', 'WeChat emoji picker')}
      className={cn(
        'wx-pop-in wx-popover-surface absolute bottom-full z-20 mb-2 flex w-80 max-w-[calc(100%-1rem)] flex-col gap-3 rounded-[12px] border border-border bg-popover p-3 text-popover-foreground shadow-lg',
        align === 'right' ? 'right-2 md:right-4' : 'left-2 md:left-3',
      )}
      onKeyDown={event => {
        if (event.key === 'Escape') {
          event.preventDefault()
          onClose()
        }
      }}
    >
      <header className="flex items-center gap-2">
        <span className="flex-1 text-sm font-medium">{t('微信表情', 'WeChat Emoji')}</span>
        <Button
          variant="ghost"
          size="icon"
          className="size-7 rounded-[6px]"
          aria-label={t('关闭表情', 'Close emoji picker')}
          onClick={onClose}
        >
          <X className="size-4" />
        </Button>
      </header>
      <div className="relative">
        <Search className="pointer-events-none absolute left-2.5 top-2.5 size-4 text-muted-foreground" />
        <Input
          autoFocus
          aria-label={t('搜索微信表情', 'Search WeChat emoji')}
          placeholder={t('搜索表情', 'Search emoji')}
          value={query}
          maxLength={50}
          className="rounded-[6px] pl-9"
          onChange={event => setQuery(event.target.value)}
        />
      </div>
      <div className="wx-scroll grid max-h-56 grid-cols-7 gap-1 overflow-y-auto overscroll-contain">
        {filtered.map(emoji => (
          <button
            key={emoji.text}
            type="button"
            title={emoji.name}
            aria-label={t('插入{emoji}', 'Insert {emoji}', {emoji: emoji.text})}
            className="flex aspect-square items-center justify-center rounded-[6px] hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            onClick={() => onPick(emoji.text)}
          >
            <img src={emoji.url} alt={emoji.name} loading="lazy" className="size-8 object-contain" />
          </button>
        ))}
      </div>
      {!filtered.length && (
        <p className="py-4 text-center text-sm text-muted-foreground">{t('未找到表情。', 'No matching emoji.')}</p>
      )}
    </section>
  )
}
