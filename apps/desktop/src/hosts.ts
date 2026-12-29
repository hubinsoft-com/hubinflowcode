// 컴퓨터 목록 상태(연결 상태·입력 대기 수)와 PC 전환: 창은 컴퓨터 하나를 보고, 바꾸면 그 컴퓨터로 다시 불러온다
import { create } from 'zustand'
import { HOST, hostAdd, hostRemove, hostsList, onAnyDaemonEvent, onHostChange, rpcOn, type HostInfo } from './ipc'
import { useStore } from './store'
import { saveLayout } from './dock'
import { isDirty, openPaths } from './editors'
import type { SessionInfo } from './proto/SessionInfo'
import type { WorkspaceInfo } from './proto/WorkspaceInfo'
import type { ProjectInfo } from './proto/ProjectInfo'

/** 원격 접속 창: 다른 컴퓨터 추가 · 이 컴퓨터 열어 주기 */
export type RemoteTab = 'add' | 'serve'

interface HostsState {
  hosts: HostInfo[]
  /** 열린 원격 접속 창 (pair: 열자마자 연결 코드를 만든다) */
  dialog: { tab: RemoteTab; pair?: boolean } | null
  /** 컴퓨터별 입력을 기다리는 에이전트 수 (이 창이 보는 컴퓨터는 store의 세션으로 센다) */
  blocked: Record<string, number>
  refresh: () => Promise<void>
}

export const useHosts = create<HostsState>((set, get) => ({
  hosts: [],
  dialog: null,
  blocked: {},
  refresh: async () => {
    const hosts = await hostsList().catch(() => [] as HostInfo[])
    set({ hosts })
    // 다른 컴퓨터는 세션 목록을 물어 입력 대기 수를 센다 (처음 물을 때 연결도 맺힌다)
    await Promise.all(hosts.filter((h) => h.key !== HOST && !h.local).map((h) => countBlocked(h.key)))
    // 연결을 맺은 뒤의 상태로 다시
    set({ hosts: await hostsList().catch(() => get().hosts) })
  },
}))

async function countBlocked(key: string) {
  try {
    const sessions = await rpcOn<SessionInfo[]>(key, 'session.list')
    const n = sessions.filter((s) => s.status?.state === 'blocked').length
    useHosts.setState((s) => ({ blocked: { ...s.blocked, [key]: n } }))
  } catch {
    useHosts.setState((s) => ({ blocked: { ...s.blocked, [key]: 0 } }))
  }
}

let started = false
/** 앱 시작 때 한 번: 목록을 읽고 연결 상태·다른 컴퓨터의 세션 변화를 따라간다 */
export function startHosts() {
  if (started) return
  started = true
  void useHosts.getState().refresh()
  const timers = new Map<string, number>()
  void onAnyDaemonEvent((m) => {
    const key = m.host ?? 'local'
    if (key === HOST || m.method !== 'session.updated') return
    window.clearTimeout(timers.get(key))
    timers.set(key, window.setTimeout(() => void countBlocked(key), 150))
  })
  void onHostChange((h) => {
    if (h.state === 'removed') {
      useHosts.setState((s) => ({ hosts: s.hosts.filter((x) => x.key !== h.key) }))
      if (h.key === HOST) void switchHost('local')
      return
    }
    useHosts.setState((s) => ({ hosts: s.hosts.map((x) => (x.key === h.key ? { ...x, state: h.state as HostInfo['state'], error: h.error } : x)) }))
    if (h.key === HOST && h.state === 'connected') {
      useStore.getState().setDisconnected(null)
      void useStore.getState().refresh()
    } else if (h.key === HOST) {
      useStore.getState().setDisconnected(h.error ?? '연결이 끊겼습니다. 다시 연결하는 중…')
    } else if (h.state === 'connected') void countBlocked(h.key)
  })
}

export const currentHost = () => useHosts.getState().hosts.find((h) => h.key === HOST)

/** 컴퓨터별로 마지막에 본 워크스페이스 (그 컴퓨터로 돌아가면 다시 연다) */
export function rememberWorkspace(id: number | null) {
  if (id != null) localStorage.setItem(`hfc-last-ws:${HOST}`, String(id))
}

const SWITCH_KEY = 'hfc-switch-workspace'

/** 창을 다시 불러온 뒤 열 워크스페이스 (PC 전환 직후 한 번만) */
export function takeSwitchTarget(): number | null {
  const v = sessionStorage.getItem(SWITCH_KEY)
  sessionStorage.removeItem(SWITCH_KEY)
  if (v) return Number(v)
  const last = localStorage.getItem(`hfc-last-ws:${HOST}`)
  return last ? Number(last) : null
}

/** 다른 컴퓨터(또는 그 컴퓨터의 워크스페이스)로 이 창을 바꾼다. 저장하지 않은 파일이 있으면 묻는다 */
export async function switchHost(key: string, workspaceId?: number) {
  const s = useStore.getState()
  if (key === HOST) {
    if (workspaceId != null) s.setActiveWorkspace(workspaceId)
    return
  }
  const dirty = openPaths().filter(isDirty)
  if (dirty.length && !window.confirm(`저장하지 않은 파일이 ${dirty.length}개 있습니다. 저장하지 않고 다른 컴퓨터로 바꿀까요?\n${dirty.map((p) => p.split('/').pop()).join(', ')}`)) return
  await saveLayout()
  if (workspaceId != null) sessionStorage.setItem(SWITCH_KEY, String(workspaceId))
  const q = new URLSearchParams(window.location.search)
  q.delete('host')
  if (key !== 'local') q.set('host', key)
  // 보조 창은 워크스페이스에 묶여 있으므로 그 번호도 바꾼다 (메인 창은 번호 없이 둔다)
  if (q.has('workspace')) {
    if (workspaceId != null) q.set('workspace', String(workspaceId))
    else q.delete('workspace')
  }
  q.delete('file')
  const qs = q.toString()
  window.location.href = `index.html${qs ? `?${qs}` : ''}`
}

/** 그 컴퓨터의 워크스페이스 목록 (타이틀 바 드롭다운) */
export async function workspacesOn(key: string): Promise<{ projects: ProjectInfo[]; workspaces: WorkspaceInfo[] }> {
  if (key === HOST) {
    const s = useStore.getState()
    return { projects: s.projects, workspaces: s.workspaces }
  }
  const [projects, workspaces] = await Promise.all([rpcOn<ProjectInfo[]>(key, 'project.list'), rpcOn<WorkspaceInfo[]>(key, 'workspace.list')])
  return { projects, workspaces }
}

export const openRemoteDialog = (tab: RemoteTab, pair = false) => useHosts.setState({ dialog: { tab, pair } })
export const closeRemoteDialog = () => useHosts.setState({ dialog: null })

/** 주소와 연결 코드로 다른 컴퓨터를 추가한다. 실패하면 이유를 던진다 */
export async function addHost(addr: string, code: string) {
  const h = await hostAdd(addr.trim(), code.trim()).catch((e) => {
    throw new Error(String(e).replace(/^Error: /, ''))
  })
  await useHosts.getState().refresh()
  useStore.getState().showToast(`${h.name}을(를) 추가했습니다. 목록에서 누르면 그 컴퓨터의 워크스페이스로 바뀝니다`)
  return h
}

export async function removeHost(h: HostInfo) {
  if (!window.confirm(`${h.name}을(를) 목록에서 지울까요?\n그 컴퓨터의 등록 목록에서도 지우려면 거기서 원격 접속 창 → 이 컴퓨터 열어 주기 → 등록된 기기에서 해제하세요.`)) return
  await hostRemove(h.key).catch((e) => useStore.getState().showToast(String(e)))
  await useHosts.getState().refresh()
}

/** 이 컴퓨터의 원격 접속 상태 (다른 컴퓨터가 여기에 붙도록) */
export interface ServeStatus {
  enabled: boolean
  /** 같은 LAN의 접속도 받는다 (아니면 Tailscale만) */
  lan: boolean
  listening: string | null
  /** 다른 컴퓨터가 넣을 주소들 (첫 번째가 기본) */
  addrs: string[]
  error: string | null
  /** 연결 코드가 살아 있다 */
  pairing: boolean
  devices: { name: string; fingerprint: string; paired_at: number; last_seen: number | null; connections: number }[]
}

export interface PairInfo {
  code: string
  addr: string
  addrs: string[]
  name: string
}

export const serveStatus = () => rpcOn<ServeStatus>('local', 'serve.status')

/** 접속 허용을 바꾸고(lan을 주면 네트워크도) 열리거나 이유가 나올 때까지 잠깐 기다린다 */
export async function setServe(on: boolean, lan?: boolean): Promise<ServeStatus> {
  await rpcOn('local', 'serve.enable', lan == null ? { on } : { on, lan })
  let st = await serveStatus()
  for (let i = 0; on && i < 30 && !st.listening && !st.error; i++) {
    await new Promise((r) => setTimeout(r, 100))
    st = await serveStatus()
  }
  return st
}

/** 일회용 연결 코드 (5분, 한 번) */
export const makePairCode = () => rpcOn<PairInfo>('local', 'serve.pair')

export const revokeDevice = (fingerprint: string) => rpcOn('local', 'serve.revoke', { device: fingerprint })
