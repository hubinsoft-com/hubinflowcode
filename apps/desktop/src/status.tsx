// 에이전트 상태 표시 도우미: 아이콘·색·우선순위, 주의 대상 점프, 포커스 보고
import { rpc } from './ipc'
import { useStore } from './store'
import { dockApi, openSessionPanel, whenLayoutLoaded } from './dock'
import type { AgentState } from './proto/AgentState'
import type { SessionInfo } from './proto/SessionInfo'

export const stateIcon: Record<AgentState, { icon: string; cls: string; label: string }> = {
  working: { icon: 'loading', cls: 'st-working', label: '작업 중' },
  blocked: { icon: 'warning', cls: 'st-blocked', label: '입력 필요' },
  done: { icon: 'pass-filled', cls: 'st-done', label: '완료 (미확인)' },
  idle: { icon: 'circle-large-outline', cls: 'st-idle', label: '대기' },
  exited: { icon: 'circle-slash', cls: 'st-exited', label: '종료' },
  unknown: { icon: 'question', cls: 'st-idle', label: '알 수 없음' },
}

const rank: Record<AgentState, number> = { blocked: 0, done: 1, exited: 2, working: 3, idle: 4, unknown: 5 }

/** 세션 목록에서 가장 급한 상태 (워크스페이스·프로젝트 전파용) */
export function worstState(sessions: SessionInfo[]): AgentState | null {
  let best: AgentState | null = null
  for (const s of sessions) {
    const st = s.status?.state
    if (!st || st === 'unknown') continue
    if (st === 'exited' && s.exit_code === 0) continue
    if (best == null || rank[st] < rank[best]) best = st
  }
  return best
}

export function StatusIcon({ state, title }: { state: AgentState | null | undefined; title?: string }) {
  if (!state) return null
  const i = stateIcon[state]
  const spin = state === 'working' ? ' codicon-modifier-spin' : ''
  return <span className={`codicon codicon-${i.icon}${spin} ${i.cls}`} title={title ?? i.label} />
}

let lastJump: number | null = null

/** 다음 주의 대상(blocked → done, 오래된 순)으로 이동한다. 같은 키를 다시 누르면 다음 대상으로. */
export async function jumpToAttention() {
  const list = await rpc<{ session_id: number; workspace_id: number | null }[]>('attention.list')
  if (list.length === 0) return useStore.getState().showToast('주의가 필요한 에이전트가 없습니다')
  const idx = list.findIndex((a) => a.session_id === lastJump)
  const next = list[(idx + 1) % list.length]
  lastJump = next.session_id
  await revealSession(next.session_id, next.workspace_id)
}

export async function revealSession(sessionId: number, workspaceId: number | null) {
  const st = useStore.getState()
  if (workspaceId != null && st.activeWorkspaceId !== workspaceId) {
    st.setActiveWorkspace(workspaceId)
    await whenLayoutLoaded(workspaceId)
  }
  const s = useStore.getState().sessions.find((x) => x.id === sessionId)
  if (s) openSessionPanel(s)
}

let focusedSession: number | null = null

/** 지금 보고 있는 세션을 데몬에 알린다 (보고 있으면 알림을 띄우지 않고 done을 idle로). */
export function reportFocus(sessionId?: number | null) {
  if (sessionId !== undefined) focusedSession = sessionId
  void rpc('client.focus', { session_id: focusedSession, app_active: document.hasFocus() }).catch(() => {})
}

export function installFocusReporting() {
  const on = () => reportFocus()
  window.addEventListener('focus', on)
  window.addEventListener('blur', on)
  const api = dockApi()
  const d = api?.onDidActivePanelChange((e) => reportFocus((e.panel?.params as any)?.sessionId ?? null))
  return () => {
    window.removeEventListener('focus', on)
    window.removeEventListener('blur', on)
    d?.dispose()
  }
}
