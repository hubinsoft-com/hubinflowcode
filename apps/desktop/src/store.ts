// 전역 UI 상태 (zustand): 프로젝트·워크스페이스·세션 목록, 활성 워크스페이스, 레이아웃 토글
import { create } from 'zustand'
import { rpc } from './ipc'
import type { ProjectInfo } from './proto/ProjectInfo'
import type { WorkspaceInfo } from './proto/WorkspaceInfo'
import type { SessionInfo } from './proto/SessionInfo'

export type ViewId = 'workspaces' | 'explorer' | 'search' | 'changes' | 'ports' | 'extensions'

export interface QuickItem {
  id: string
  label: string
  description?: string
  detail?: string
  icon?: string
}

export interface QuickInputRequest {
  placeholder: string
  items?: QuickItem[]
  /** 항목 없이 텍스트만 받는 입력 */
  textOnly?: boolean
  value?: string
  /** 입력할 때마다 항목을 새로 가져온다 (빠른 열기 등) */
  onQuery?: (text: string) => Promise<QuickItem[]>
  onAccept: (item: QuickItem | null, text: string) => void
}

interface State {
  connected: boolean
  /** 보고 있는 다른 컴퓨터와 연결이 끊겼을 때 그 이유 (붙어 있으면 null) */
  disconnected: string | null
  setDisconnected: (why: string | null) => void
  projects: ProjectInfo[]
  workspaces: WorkspaceInfo[]
  sessions: SessionInfo[]
  activeWorkspaceId: number | null
  sidebarVisible: boolean
  panelVisible: boolean
  activeView: ViewId
  quick: QuickInputRequest | null
  toast: string | null
  /** "폴더에서 찾기"가 검색 뷰에 넘기는 포함 glob */
  searchInclude: string | null
  findInFolder: (include: string) => void
  refresh: () => Promise<void>
  setActiveWorkspace: (id: number | null) => void
  setView: (v: ViewId) => void
  toggleSidebar: () => void
  togglePanel: (v?: boolean) => void
  openQuick: (q: QuickInputRequest | null) => void
  showToast: (msg: string) => void
}

export const useStore = create<State>((set, get) => ({
  connected: false,
  disconnected: null,
  setDisconnected: (why) => set({ disconnected: why }),
  projects: [],
  workspaces: [],
  sessions: [],
  activeWorkspaceId: null,
  sidebarVisible: true,
  panelVisible: false,
  activeView: 'workspaces',
  quick: null,
  toast: null,
  searchInclude: null,
  findInFolder: (include) => set({ searchInclude: include, activeView: 'search', sidebarVisible: true }),
  refresh: async () => {
    const [projects, workspaces, sessions] = await Promise.all([
      rpc<ProjectInfo[]>('project.list'),
      rpc<WorkspaceInfo[]>('workspace.list'),
      rpc<SessionInfo[]>('session.list'),
    ])
    set({ projects, workspaces, sessions, connected: true })
    const active = get().activeWorkspaceId
    if (active != null && !workspaces.some((w) => w.id === active)) set({ activeWorkspaceId: null })
  },
  setActiveWorkspace: (id) => set({ activeWorkspaceId: id }),
  setView: (v) => set((s) => ({ activeView: v, sidebarVisible: s.activeView === v ? !s.sidebarVisible : true })),
  toggleSidebar: () => set((s) => ({ sidebarVisible: !s.sidebarVisible })),
  togglePanel: (v) => set((s) => ({ panelVisible: v ?? !s.panelVisible })),
  openQuick: (q) => set({ quick: q }),
  showToast: (msg) => {
    set({ toast: msg })
    setTimeout(() => {
      if (get().toast === msg) set({ toast: null })
    }, 4000)
  },
}))

export const activeWorkspace = (s: State) => s.workspaces.find((w) => w.id === s.activeWorkspaceId) ?? null
export const projectOf = (s: State, ws: WorkspaceInfo | null) => (ws ? s.projects.find((p) => p.id === ws.project_id) ?? null : null)
