import {useEffect, useState} from 'react'

export function useWorkspaceRoute() {
  const [chatOnly, setChatOnly] = useState(() => {
    const startInManage = window.location.pathname === '/manage'
    if (startInManage) {
      window.history.replaceState(window.history.state, '', `/${window.location.hash}`)
    }
    return !startInManage
  })
  const navigate = (chat: boolean) => {
    setChatOnly(chat)
  }
  return {chatOnly, navigate}
}

/** Use the visible viewport when a mobile keyboard shrinks/pans the page. */
export function useWorkspaceViewport() {
  useEffect(() => {
    const viewport = window.visualViewport
    const root = document.documentElement
    let baselineHeight = Math.max(window.innerHeight, viewport?.height || 0)

    const update = () => {
      if (viewport && viewport.scale !== 1) return
      const layoutHeight = window.innerHeight
      const visibleHeight = Math.round(viewport?.height || layoutHeight)
      const offsetTop = Math.max(0, Math.round(viewport?.offsetTop || 0))
      if (visibleHeight > baselineHeight || Math.abs(layoutHeight - baselineHeight) > 220) {
        baselineHeight = Math.max(layoutHeight, visibleHeight)
      }
      const keyboardOpen = baselineHeight - visibleHeight > 110
      root.style.setProperty('--workspace-height', `${visibleHeight}px`)
      root.style.setProperty('--workspace-top', `${offsetTop}px`)
      if (keyboardOpen) {
        root.setAttribute('data-keyboard-open', 'true')
      } else {
        root.removeAttribute('data-keyboard-open')
        // iOS Safari can leave a stale document scroll offset after the keyboard dismisses.
        if (window.scrollY !== 0 && offsetTop === 0) {
          window.scrollTo(0, 0)
        }
      }
    }
    update()
    viewport?.addEventListener('resize', update)
    viewport?.addEventListener('scroll', update)
    window.addEventListener('resize', update)
    window.addEventListener('orientationchange', update)
    return () => {
      viewport?.removeEventListener('resize', update)
      viewport?.removeEventListener('scroll', update)
      window.removeEventListener('resize', update)
      window.removeEventListener('orientationchange', update)
      root.style.removeProperty('--workspace-height')
      root.style.removeProperty('--workspace-top')
      root.removeAttribute('data-keyboard-open')
    }
  }, [])
}

/** Consult mounted editors' existing guards without initiating a navigation. */
export function editorsAllowReload() {
  return window.dispatchEvent(new Event('beforeunload', {cancelable: true}))
}
