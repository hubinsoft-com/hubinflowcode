// GitHub Desktop식 Changes·기록 탭 상태: 미커밋 파일·체크 해제 목록, 원격 동기화 상태, 커밋 기록과 그 동작(커밋·버리기·fetch/pull/push·diff 열기)
import { create } from 'zustand'
import { rpc } from './ipc'
import { activeWorkspace, useStore } from './store'
import { dockApi } from './dock'
import { editorGroup } from './editors'
import { monaco, languageOf } from './monaco'
import type { ChangedFile } from './review'

export interface SyncStatus {
  branch: string | null
  upstream: string | null
  ahead: number
  behind: number
  has_remote: boolean
  last_fetch_ms: number | null
  head: string | null
}

export interface CommitInfo {
  hash: string
  short: string
  subject: string
  body: string
  author: string
  time: number
  unpushed: boolean
}

const PAGE = 100

interface GitState {
  wsId: number | null
  files: ChangedFile[]
  /** 체크를 푼 파일 (기본은 모두 체크 — 새로 생긴 파일도 체크된 채로 나온다) */
  excluded: Set<string>
  sync: SyncStatus | null
  log: CommitInfo[]
  logMore: boolean
  busy: string | null
  refreshChanges: () => Promise<void>
  refreshSync: () => Promise<SyncStatus | null>
  refreshLog: (more?: boolean) => Promise<void>
  toggle: (path: string) => void
  setAll: (on: boolean) => void
}

const ws = () => activeWorkspace(useStore.getState())

export const useGit = create<GitState>((set, get) => ({
  wsId: null,
  files: [],
  excluded: new Set(),
  sync: null,
  log: [],
  logMore: false,
  busy: null,
  refreshChanges: async () => {
    const w = ws()
    if (!w) return set({ files: [], wsId: null })
    // 워크스페이스가 바뀌면 체크 해제 목록·기록을 비운다
    if (get().wsId !== w.id) set({ wsId: w.id, excluded: new Set(), log: [], sync: null })
    const r = await rpc<{ files: ChangedFile[] }>('review.files', { workspace_id: w.id, scope: 'uncommitted' }).catch(() => ({ files: [] }))
    if (ws()?.id !== w.id) return
    const live = new Set(r.files.map((f) => f.path))
    set({ files: r.files, excluded: new Set([...get().excluded].filter((p) => live.has(p))) })
  },
  refreshSync: async () => {
    const w = ws()
    if (!w) return null
    const s = await rpc<SyncStatus>('git.sync_status', { workspace_id: w.id }).catch(() => null)
    if (ws()?.id === w.id) set({ sync: s })
    return s
  },
  refreshLog: async (more = false) => {
    const w = ws()
    if (!w) return set({ log: [] })
    const skip = more ? get().log.length : 0
    const page = await rpc<CommitInfo[]>('git.log', { workspace_id: w.id, skip, limit: PAGE }).catch(() => [])
    if (ws()?.id !== w.id) return
    set({ log: more ? [...get().log, ...page] : page, logMore: page.length === PAGE })
  },
  toggle: (path) => {
    const ex = new Set(get().excluded)
    if (ex.has(path)) ex.delete(path)
    else ex.add(path)
    set({ excluded: ex })
  },
  setAll: (on) => set({ excluded: on ? new Set() : new Set(get().files.map((f) => f.path)) }),
}))

const toast = (m: string) => useStore.getState().showToast(m)

async function refreshAll() {
  const g = useGit.getState()
  await Promise.all([g.refreshChanges(), g.refreshSync(), g.refreshLog()])
}

/** 체크된 파일만 커밋한다. 이름 변경은 옛 경로도 함께 보낸다. */
export async function commitSelected(summary: string, description: string): Promise<boolean> {
  const w = ws()
  const { files, excluded } = useGit.getState()
  const picked = files.filter((f) => !excluded.has(f.path))
  if (!w || !summary.trim() || picked.length === 0) return false
  const paths = picked.flatMap((f) => (f.orig_path ? [f.path, f.orig_path] : [f.path]))
  const message = description.trim() ? `${summary.trim()}\n\n${description.trim()}` : summary.trim()
  useGit.setState({ busy: 'commit' })
  try {
    await rpc('git.commit', { workspace_id: w.id, message, paths })
    await refreshAll()
    return true
  } catch (e) {
    toast(`커밋 실패: ${e}`)
    return false
  } finally {
    useGit.setState({ busy: null })
  }
}

/** 변경 버리기 (확인 후). 지금 내용은 휴지통으로 옮겨 되살릴 수 있다. */
export function confirmDiscard(files: ChangedFile[]) {
  const w = ws()
  if (!w || files.length === 0) return
  const what = files.length === 1 ? files[0].path : `파일 ${files.length}개`
  useStore.getState().openQuick({
    placeholder: `${what}의 변경을 버릴까요? (지금 내용은 휴지통으로 옮겨집니다)`,
    items: [
      { id: 'yes', label: '변경 버리기', description: what, icon: 'discard' },
      { id: 'no', label: '취소', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id !== 'yes') return
      const paths = files.flatMap((f) => (f.orig_path ? [f.path, f.orig_path] : [f.path]))
      void rpc<{ discarded: string[] }>('git.discard', { workspace_id: w.id, paths })
        .then(() => useGit.getState().refreshChanges())
        .catch((e) => toast(`버리기 실패: ${e}`))
    },
  })
}

export type SyncAction = 'none' | 'publish' | 'pull' | 'push' | 'fetch'

/** GitHub Desktop처럼 상황에 맞는 동기화 동작 하나: 원격 없음 → 없음, 추적 브랜치 없음 → 게시, 뒤처짐 → pull, 앞섬 → push, 그 외 fetch */
export function syncAction(s: SyncStatus | null): SyncAction {
  if (!s || !s.has_remote || !s.branch) return 'none'
  if (!s.upstream) return 'publish'
  if (s.behind > 0) return 'pull'
  if (s.ahead > 0) return 'push'
  return 'fetch'
}

export async function runSync() {
  const w = ws()
  const action = syncAction(useGit.getState().sync)
  if (!w || action === 'none' || useGit.getState().busy) return
  useGit.setState({ busy: action })
  try {
    const method = action === 'pull' ? 'git.pull' : action === 'fetch' ? 'git.fetch' : 'git.push'
    await rpc(method, { workspace_id: w.id })
    await refreshAll()
  } catch (e) {
    toast(`${action} 실패: ${e}`)
  } finally {
    useGit.setState({ busy: null })
  }
}

export function commitFiles(hash: string) {
  const w = ws()
  if (!w) return Promise.resolve([] as ChangedFile[])
  return rpc<ChangedFile[]>('git.commit_files', { workspace_id: w.id, commit: hash })
}

/** 커밋 전후를 읽기 전용 diff 탭으로 연다 */
export async function openCommitDiff(c: CommitInfo, f: ChangedFile) {
  const w = ws()
  const api = dockApi()
  if (!w || !api) return
  const id = `g:${c.hash}:${f.path}`
  if (api.getPanel(id)) return api.getPanel(id)!.api.setActive()
  const pair = await rpc<{ original: string | null; modified: string | null }>('git.commit_file', { workspace_id: w.id, commit: c.hash, path: f.path, orig_path: f.orig_path })
  const lang = languageOf(f.path)
  const model = (side: string, text: string | null) => {
    const uri = monaco.Uri.parse(`hfc-commit:/${c.hash}/${side}/${f.path}`)
    return monaco.editor.getModel(uri) ?? monaco.editor.createModel(text ?? '', lang, uri)
  }
  const o = model('a', pair.original)
  const m = model('b', pair.modified)
  const ref = editorGroup()
  api.addPanel({
    id,
    component: 'diff',
    title: `${f.path.split('/').pop()} (${c.short})`,
    params: { original: o.uri.toString(), modified: m.uri.toString(), readOnly: true },
    position: ref ? { referenceGroup: ref.id } : undefined,
  })
}

const rtf = new Intl.RelativeTimeFormat('ko', { numeric: 'auto' })
/** "3분 전" 같은 상대 시각 */
export function ago(ms: number) {
  const s = Math.round((ms - Date.now()) / 1000)
  const units: [Intl.RelativeTimeFormatUnit, number][] = [
    ['year', 31536000],
    ['month', 2592000],
    ['week', 604800],
    ['day', 86400],
    ['hour', 3600],
    ['minute', 60],
  ]
  for (const [u, n] of units) if (Math.abs(s) >= n) return rtf.format(Math.trunc(s / n), u)
  return '방금'
}
