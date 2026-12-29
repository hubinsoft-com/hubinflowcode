// 편집기 영역(dockview) API 보관과 워크스페이스별 레이아웃 저장·복원
import type { DockviewApi } from 'dockview-react'
import { rpc } from './ipc'
import { useStore } from './store'
import type { SessionInfo } from './proto/SessionInfo'
import type { WorkspaceInfo } from './proto/WorkspaceInfo'

let api: DockviewApi | null = null
let loading = false
let saveTimer: number | undefined
/** 현재 dockview에 올라가 있는 레이아웃의 워크스페이스 */
let loadedWorkspace: number | null = null
const bottomSessions = new Map<number, number | null>()
/** 마지막으로 요청된 워크스페이스 (진행 중인 전환 포함) */
let target: number | null | undefined
/** 전환마다 증가. 늦게 끝난 이전 전환은 이 값이 달라졌으면 손을 뗀다. */
let generation = 0
/** 레이아웃 복원이 끝나길 기다리는 쪽 (워크스페이스별) */
const loadWaiters = new Map<number, (() => void)[]>()

export function setDockApi(a: DockviewApi) {
  api = a
  a.onDidLayoutChange(() => scheduleSave())
}

export function dockApi() {
  return api
}

export function panelId(sessionId: number) {
  return `s:${sessionId}`
}

export function sessionTitle(s: SessionInfo) {
  return s.title && s.title.length < 40 ? `${s.name} · ${s.title}` : s.name
}

/** 세션을 편집기 영역 탭으로 연다 (이미 있으면 활성화). */
export function openSessionPanel(s: SessionInfo, direction?: 'right' | 'below', groupId?: string) {
  if (!api) return
  const existing = api.getPanel(panelId(s.id))
  if (existing) {
    existing.api.setActive()
    return
  }
  const active = api.activePanel
  api.addPanel({
    id: panelId(s.id),
    component: 'terminal',
    title: sessionTitle(s),
    params: { sessionId: s.id },
    position: groupId && api.getGroup(groupId) ? { referenceGroup: groupId } : direction && active ? { referencePanel: active.id, direction } : undefined,
  })
}

/** 워크스페이스 레이아웃(저장된 하단 셸 포함) 복원이 끝나면 resolve */
export function whenLayoutLoaded(wsId: number): Promise<void> {
  if (loadedWorkspace === wsId && target === wsId && !loading) return Promise.resolve()
  return new Promise((resolve) => loadWaiters.set(wsId, [...(loadWaiters.get(wsId) ?? []), resolve]))
}

export function bottomSessionOf(wsId: number) {
  return bottomSessions.get(wsId) ?? null
}

export function setBottomSession(wsId: number, sid: number | null) {
  bottomSessions.set(wsId, sid)
  scheduleSave()
}

function scheduleSave() {
  if (loading) return
  window.clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => void saveLayout(), 400)
}

export async function saveLayout() {
  if (!api || loadedWorkspace == null || loading) return
  const layout = JSON.stringify({ v: 1, dock: api.toJSON(), bottomSessionId: bottomSessions.get(loadedWorkspace) ?? null })
  await rpc('workspace.layout.set', { workspace_id: loadedWorkspace, layout }).catch(() => {})
}

/** 워크스페이스를 바꿀 때: 이전 레이아웃 저장 → 비우기 → 새 레이아웃 복원(없으면 기본 레이아웃). */
export async function switchLayout(ws: WorkspaceInfo | null) {
  if (!api) return
  const id = ws?.id ?? null
  if ((target === undefined ? loadedWorkspace : target) === id) return
  target = id
  // 빠르게 연달아 바꾸면 이전 전환이 await 뒤에 다른 워크스페이스의 dock을 건드리지 않도록 세대를 확인한다
  const gen = ++generation
  const stale = () => gen !== generation
  window.clearTimeout(saveTimer)
  await saveLayout()
  if (stale()) return
  loading = true
  try {
    api.clear()
    loadedWorkspace = id
    if (!ws) return
    const sessions = useStore.getState().sessions.filter((s) => s.workspace_id === ws.id)
    const live = new Set(sessions.map((s) => s.id))
    const { layout } = await rpc<{ layout: string | null }>('workspace.layout.get', { workspace_id: ws.id })
    if (stale()) return
    let restored = false
    if (layout && layout.length > 2) {
      try {
        const parsed = JSON.parse(layout)
        bottomSessions.set(ws.id, parsed.bottomSessionId != null && live.has(parsed.bottomSessionId) ? parsed.bottomSessionId : null)
        if (parsed.dock) {
          api.fromJSON(parsed.dock)
          for (const p of [...api.panels]) {
            const params = p.params as any
            // 파일 탭은 유지, 세션 탭은 살아 있는 세션만, diff 탭은 복원하지 않는다
            if (params?.path) continue
            if (params?.reviewPath) {
              p.api.close()
              continue
            }
            const sid = params?.sessionId
            if (sid == null || !live.has(sid)) p.api.close()
          }
          restored = api.panels.length > 0
        }
      } catch {
        api.clear()
      }
    }
    if (!restored) {
      // 기본 레이아웃: 워크스페이스의 에이전트·셸 세션을 탭으로, 없으면 셸 하나를 띄운다.
      const bottom = bottomSessions.get(ws.id)
      const visible = sessions.filter((s) => s.id !== bottom && s.kind !== 'service' && s.exit_code == null)
      if (visible.length === 0) {
        const s = await rpc<SessionInfo>('session.spawn', { workspace_id: ws.id, kind: 'shell', cols: 100, rows: 30 })
        if (stale()) return
        visible.push(s)
      }
      visible.forEach((s, i) => openSessionPanel(s, i === 0 ? undefined : 'right'))
    }
  } finally {
    if (!stale()) {
      loading = false
      if (ws) {
        loadWaiters.get(ws.id)?.forEach((resolve) => resolve())
        loadWaiters.delete(ws.id)
      }
    }
  }
  if (!stale()) scheduleSave()
}
