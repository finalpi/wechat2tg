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
    const update = () => {
      if (viewport && viewport.scale !== 1) return
      document.documentElement.style.setProperty('--workspace-height', `${viewport?.height || window.innerHeight}px`)
      document.documentElement.style.setProperty('--workspace-top', `${viewport?.offsetTop || 0}px`)
    }
    update()
    viewport?.addEventListener('resize', update)
    viewport?.addEventListener('scroll', update)
    window.addEventListener('resize', update)
    return () => {
      viewport?.removeEventListener('resize', update)
      viewport?.removeEventListener('scroll', update)
      window.removeEventListener('resize', update)
      document.documentElement.style.removeProperty('--workspace-height')
      document.documentElement.style.removeProperty('--workspace-top')
    }
  }, [])
}

/** Consult mounted editors' existing guards without initiating a navigation. */
export function editorsAllowReload() {
  return window.dispatchEvent(new Event('beforeunload', {cancelable: true}))
}
