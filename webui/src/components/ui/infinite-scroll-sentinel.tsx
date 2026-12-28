import {useEffect, useRef} from 'react'
import {Spinner} from '@/components/ui/spinner'
import {cn} from '@/lib/utils'

function findScrollParent(el: HTMLElement | null): HTMLElement | null {
  let node = el?.parentElement || null
  while (node && node !== document.body && node !== document.documentElement) {
    const style = window.getComputedStyle(node)
    if (/(auto|scroll|overlay)/.test(style.overflowY)) {
      return node
    }
    node = node.parentElement
  }
  return null
}

/**
 * Passive scroll sentinel that triggers `onLoadMore` automatically when scrolled near the edge.
 * Replaces manual "Load more" buttons across lists, pickers, search results, and feeds.
 */
export function InfiniteScrollSentinel({
  hasMore,
  loading,
  onLoadMore,
  rootMargin = '220px 0px',
  className,
}: {
  hasMore: boolean
  loading: boolean
  onLoadMore: () => void
  rootMargin?: string
  className?: string
}) {
  const ref = useRef<HTMLDivElement>(null)
  const loadMoreRef = useRef(onLoadMore)
  loadMoreRef.current = onLoadMore
  const loadingRef = useRef(loading)
  loadingRef.current = loading

  useEffect(() => {
    const el = ref.current
    if (!hasMore || !el) return

    const trigger = () => {
      if (!loadingRef.current) {
        loadMoreRef.current()
      }
    }

    if (typeof IntersectionObserver === 'undefined') {
      return
    }

    const root = findScrollParent(el)
    const observer = new IntersectionObserver(
      entries => {
        if (entries.some(entry => entry.isIntersecting)) {
          trigger()
        }
      },
      {root, rootMargin},
    )
    observer.observe(el)
    return () => observer.disconnect()
  }, [hasMore, loading, rootMargin])

  if (!hasMore && !loading) return null

  return (
    <div
      ref={ref}
      aria-hidden={!loading}
      className={cn('flex min-h-6 w-full shrink-0 items-center justify-center py-2', className)}
    >
      {loading && <Spinner className="size-3.5 text-muted-foreground" />}
    </div>
  )
}
