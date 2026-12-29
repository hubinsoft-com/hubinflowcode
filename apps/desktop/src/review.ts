// 리뷰 상태: 범위·변경 파일·코멘트, 리뷰 탭 열기, 코멘트 추가·전송
import { create } from 'zustand'
import { rpc } from './ipc'
import { activeWorkspace, useStore } from './store'
import { dockApi } from './dock'
import type { SessionInfo } from './proto/SessionInfo'
import { keyLabel } from './platform'

export type Scope = 'turn' | 'uncommitted' | 'branch'

export interface ChangedFile {
  path: string
  status: string
  added: number | null
  removed: number | null
  /** 이름 변경·복사의 원래 경로 */
  orig_path?: string
}

export interface Comment {
  id: number
  path: string
  line_start: number
  line_end: number
  quote: string
  body: string
  state: 'draft' | 'sent'
  sent_to: number | null
}

interface ReviewState {
  scope: Scope
  base: string
  files: ChangedFile[]
  comments: Comment[]
  loading: boolean
  setScope: (s: Scope) => void
  refresh: () => Promise<void>
}

export const useReview = create<ReviewState>((set, get) => ({
  scope: 'uncommitted',
  base: 'HEAD',
  files: [],
  comments: [],
  loading: false,
  setScope: (scope) => {
    set({ scope })
    void get().refresh()
  },
  refresh: async () => {
    const ws = activeWorkspace(useStore.getState())
    if (!ws) return set({ files: [], comments: [] })
    set({ loading: true })
    try {
      const [r, comments] = await Promise.all([
        rpc<{ base: string; files: ChangedFile[] }>('review.files', { workspace_id: ws.id, scope: get().scope }),
        rpc<Comment[]>('comment.list', { workspace_id: ws.id }),
      ])
      set({ base: r.base, files: r.files, comments })
    } catch (e) {
      set({ files: [], comments: [] })
      useStore.getState().showToast(String(e))
    } finally {
      set({ loading: false })
    }
  },
}))

/** at: 리뷰 탭 범위 대신 쓸 기준 (Changes 탭은 항상 미커밋 = HEAD) */
export function openReview(path: string, at?: { scope: Scope; base: string }) {
  const ws = activeWorkspace(useStore.getState())
  const api = dockApi()
  if (!ws || !api) return
  const { scope, base } = at ?? useReview.getState()
  const id = `r:${path}`
  const existing = api.getPanel(id)
  if (existing) {
    existing.api.updateParameters({ workspaceId: ws.id, reviewPath: path, root: ws.path, base, scope })
    existing.api.setActive()
    return
  }
  const editorPanel = api.panels.find((p) => p.id.startsWith('f:') || p.id.startsWith('r:'))
  api.addPanel({
    id,
    component: 'review',
    title: path.split('/').pop()!,
    params: { workspaceId: ws.id, reviewPath: path, root: ws.path, base, scope },
    position: editorPanel ? { referenceGroup: editorPanel.group.id } : api.groups[0] ? { referenceGroup: api.groups[0].id, direction: 'left' } : undefined,
  })
}

export function addComment(path: string, lineStart: number, lineEnd: number, quote: string) {
  const ws = activeWorkspace(useStore.getState())
  if (!ws) return
  useStore.getState().openQuick({
    placeholder: `코멘트 — ${path}:${lineStart === lineEnd ? lineStart : `${lineStart}-${lineEnd}`}`,
    textOnly: true,
    onAccept: (_, text) => {
      const body = text.trim()
      if (!body) return
      void rpc('comment.add', { workspace_id: ws.id, path, line_start: lineStart, line_end: lineEnd, quote, body }).then(() => useReview.getState().refresh())
    },
  })
}

export function deleteComment(id: number) {
  const ws = activeWorkspace(useStore.getState())
  void rpc('comment.delete', { id, workspace_id: ws?.id }).then(() => useReview.getState().refresh())
}

/** 초안 코멘트를 에이전트에게 보낸다. 대상이 여럿이면 고르게 한다. */
export function submitComments() {
  const st = useStore.getState()
  const ws = activeWorkspace(st)
  if (!ws) return
  const drafts = useReview.getState().comments.filter((c) => c.state === 'draft')
  if (drafts.length === 0) return st.showToast('보낼 코멘트가 없습니다')
  const agents = st.sessions.filter((s: SessionInfo) => s.workspace_id === ws.id && s.exit_code == null && (s.kind === 'agent' || s.status))
  const send = (sid: number) =>
    void rpc<{ sent: number }>('review.submit', { workspace_id: ws.id, session_id: sid })
      .then((r) => {
        st.showToast(`코멘트 ${r.sent}개를 보냈습니다`)
        void useReview.getState().refresh()
      })
      .catch((e) => st.showToast(String(e)))
  if (agents.length === 1) return send(agents[0].id)
  if (agents.length === 0) return st.showToast(`이 워크스페이스에 에이전트가 없습니다 (${keyLabel('⌘⇧T')})`)
  st.openQuick({
    placeholder: `코멘트 ${drafts.length}개를 보낼 에이전트`,
    items: agents.map((a) => ({ id: String(a.id), label: a.name, description: a.status?.state ?? '', icon: 'hubot' })),
    onAccept: (item) => item && send(Number(item.id)),
  })
}

export interface Checkpoint {
  ref: string
  commit: string
  created_ms: number
  label: string
}

export async function listCheckpoints(): Promise<Checkpoint[]> {
  const ws = activeWorkspace(useStore.getState())
  if (!ws) return []
  return rpc<Checkpoint[]>('checkpoint.list', { workspace_id: ws.id }).catch(() => [])
}

/** 체크포인트 시점으로 파일을 되돌린다 (확인 후). 에이전트 대화는 되돌릴 수 없다. */
export function restoreCheckpoint(cp: Checkpoint) {
  const st = useStore.getState()
  const ws = activeWorkspace(st)
  if (!ws) return
  st.openQuick({
    placeholder: `${new Date(cp.created_ms).toLocaleTimeString()} 시점으로 파일을 되돌릴까요? (에이전트 대화는 그대로, 지금 상태도 체크포인트로 남김)`,
    items: [
      { id: 'yes', label: '파일 되돌리기', description: cp.label, icon: 'discard' },
      { id: 'no', label: '취소', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id !== 'yes') return
      void rpc<{ restored: string[] }>('checkpoint.restore', { workspace_id: ws.id, commit: cp.commit })
        .then((r) => {
          st.showToast(`파일 ${r.restored.length}개를 되돌렸습니다`)
          void useReview.getState().refresh()
        })
        .catch((e) => st.showToast(String(e)))
    },
  })
}

export async function commitAll(message: string) {
  const ws = activeWorkspace(useStore.getState())
  if (!ws || !message.trim()) return
  await rpc('git.commit', { workspace_id: ws.id, message })
  await useReview.getState().refresh()
}

export async function pushAndPr() {
  const st = useStore.getState()
  const ws = activeWorkspace(st)
  if (!ws) return
  try {
    await rpc('git.push', { workspace_id: ws.id })
  } catch (e) {
    return st.showToast(`push 실패: ${e}`)
  }
  st.openQuick({
    placeholder: 'PR 제목 (GitHub CLI gh 필요)',
    textOnly: true,
    value: ws.branch ?? '',
    onAccept: (_, title) => {
      if (!title.trim()) return
      void rpc<{ url: string }>('pr.create', { workspace_id: ws.id, title, body: '' })
        .then((r) => {
          st.showToast(`PR: ${r.url}`)
          if (r.url.startsWith('http')) void rpc('os.open_url', { url: r.url.split(/\s/).pop() })
        })
        .catch((e) => st.showToast(String(e)))
    },
  })
}
