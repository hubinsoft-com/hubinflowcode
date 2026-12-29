// 사이드바: 활동 바에서 고른 뷰를 보여 준다 (기본 Workspaces). 오른쪽 경계를 끌어 너비를 바꾸고 기억한다
import { useState } from 'react'
import { useStore } from '../store'
import { WorkspacesView } from './WorkspacesView'
import { ExplorerView } from './ExplorerView'
import { SearchView } from './SearchView'
import { ChangesView } from './ChangesView'
import { PortsView } from './PortsView'
import { ExtensionsView } from './ExtensionsView'
import { ComputersSection } from './ComputersSection'
import { addDroppedFolders, openFolder } from '../commands'
import { keyLabel } from '../platform'

const titles = { workspaces: 'WORKSPACES', explorer: 'EXPLORER', search: 'SEARCH', changes: 'CHANGES', ports: 'PORTS & SERVICES', extensions: 'EXTENSIONS' }

export const SIDEBAR_DEFAULT = 280
const SIDEBAR_MIN = 170
const KEY = 'hfc.sidebarWidth'
/** 편집기 영역이 최소 300px은 남도록 */
const clamp = (w: number) => Math.round(Math.max(SIDEBAR_MIN, Math.min(w, window.innerWidth - 300)))

export function SideBar() {
  const view = useStore((s) => s.activeView)
  const [width, setWidth] = useState(() => clamp(Number(localStorage.getItem(KEY)) || SIDEBAR_DEFAULT))
  const [dragging, setDragging] = useState(false)
  const [dropping, setDropping] = useState(false)
  const save = (w: number) => {
    setWidth(w)
    localStorage.setItem(KEY, String(w))
  }
  // VS Code처럼: 경계를 끌어 너비 조절, 두 번 누르면 기본 너비
  const startDrag = (e: React.PointerEvent) => {
    e.preventDefault()
    const x0 = e.clientX
    const w0 = width
    let w = w0
    setDragging(true)
    document.body.classList.add('sash-dragging')
    const move = (ev: PointerEvent) => {
      w = clamp(w0 + ev.clientX - x0)
      setWidth(w)
    }
    const up = () => {
      window.removeEventListener('pointermove', move)
      window.removeEventListener('pointerup', up)
      document.body.classList.remove('sash-dragging')
      setDragging(false)
      save(w)
    }
    window.addEventListener('pointermove', move)
    window.addEventListener('pointerup', up)
  }
  // Finder 폴더를 Workspaces 뷰에 놓으면 워크스페이스로 등록한다.
  // WebKit은 끌기 대상이 바뀐 순간(덮개가 뜰 때) dragenter만 보내므로 dragover와 함께 받아야 그때 놓아도 거부되지 않는다
  const acceptFolders = (e: React.DragEvent) => {
    if (view !== 'workspaces' || !e.dataTransfer.types.includes('Files')) return
    e.preventDefault()
    e.dataTransfer.dropEffect = 'copy'
    setDropping(true)
  }
  return (
    <div
      className="sidebar"
      style={{ width }}
      onDragEnter={acceptFolders}
      onDragOver={acceptFolders}
      onDrop={(e) => {
        if (!dropping) return
        e.preventDefault()
        setDropping(false)
        void addDroppedFolders()
      }}
    >
      {/* 자식이 없는 덮개가 끌기를 받으므로 dragleave는 사이드바를 벗어날 때만 온다 */}
      {dropping && (
        <div className="sidebar-drop" onDragLeave={() => setDropping(false)}>
          폴더를 놓으면 워크스페이스로 등록합니다
        </div>
      )}
      <div className={`sidebar-sash ${dragging ? 'active' : ''}`} onPointerDown={startDrag} onDoubleClick={() => save(SIDEBAR_DEFAULT)} title="끌어서 너비 조절 · 두 번 누르면 기본 너비" />
      <div className="sidebar-title">
        <span>{titles[view]}</span>
        {view === 'workspaces' && (
          <span className="sidebar-title-actions">
            <button title={`새 워크스페이스 — 폴더 열기 (${keyLabel('⌘O')})`} onClick={() => void openFolder()}>
              <span className="codicon codicon-add" />
            </button>
          </span>
        )}
      </div>
      <div className="sidebar-body">
        {view === 'workspaces' && <ComputersSection />}
        {view === 'workspaces' ? <WorkspacesView /> : view === 'explorer' ? <ExplorerView /> : view === 'search' ? <SearchView /> : view === 'changes' ? <ChangesView /> : view === 'extensions' ? <ExtensionsView /> : <PortsView />}
      </div>
    </div>
  )
}
