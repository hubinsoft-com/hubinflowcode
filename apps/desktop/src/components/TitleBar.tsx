// 타이틀 바: 창 끌기 영역, 컴퓨터·워크스페이스 전환(왼쪽 PC 목록 + 오른쪽 그 PC의 워크스페이스), 가운데 검색 상자, 주의 벨
import { useEffect, useRef, useState } from 'react'
import { activeWorkspace, projectOf, useStore } from '../store'
import { showCommands } from '../commands'
import { jumpToAttention } from '../status'
import { keyLabel } from '../platform'
import { HOST, type HostInfo } from '../ipc'
import { openRemoteDialog, switchHost, useHosts, workspacesOn } from '../hosts'
import { HostDot, hostIcon } from './ComputersSection'
import type { ProjectInfo } from '../proto/ProjectInfo'
import type { WorkspaceInfo } from '../proto/WorkspaceInfo'

export function TitleBar() {
  const ws = useStore(activeWorkspace)
  const project = useStore((s) => projectOf(s, activeWorkspace(s)))
  const host = useHosts((s) => s.hosts.find((h) => h.key === HOST))
  const many = useHosts((s) => s.hosts.length > 1)
  const [open, setOpen] = useState(false)
  return (
    <div className="titlebar" data-tauri-drag-region>
      <div className="titlebar-left" data-tauri-drag-region>
        <button className="titlebar-ws" onClick={() => setOpen((v) => !v)} title="컴퓨터·워크스페이스 전환">
          {(many || HOST !== 'local') && host && (
            <>
              <span className={`codicon codicon-${hostIcon(host)}`} />
              <span>{host.name}</span>
              <span className="titlebar-sep">▸</span>
            </>
          )}
          <span className={`codicon codicon-${ws?.kind === 'worktree' ? 'git-branch' : 'folder'}`} />
          <span>{project ? `${project.name} ▸ ${ws?.name}` : '워크스페이스 없음'}</span>
          <span className="codicon codicon-chevron-down" />
        </button>
        {open && <HostSwitcher onClose={() => setOpen(false)} />}
      </div>
      <button className="titlebar-search" onClick={showCommands}>
        <span className="codicon codicon-search" /> 명령·워크스페이스 검색 <kbd>{keyLabel('⌘⇧P')}</kbd>
      </button>
      <div className="titlebar-right" data-tauri-drag-region>
        <AttentionBell />
      </div>
    </div>
  )
}

/** 왼쪽은 컴퓨터, 오른쪽은 고른(마우스를 올린) 컴퓨터의 워크스페이스. 워크스페이스를 누르면 그 컴퓨터로 바꿔 연다 */
function HostSwitcher({ onClose }: { onClose: () => void }) {
  const hosts = useHosts((s) => s.hosts)
  const blocked = useHosts((s) => s.blocked)
  const activeId = useStore((s) => s.activeWorkspaceId)
  const [pick, setPick] = useState(HOST)
  const [list, setList] = useState<{ projects: ProjectInfo[]; workspaces: WorkspaceInfo[] } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let alive = true
    setList(null)
    setError(null)
    workspacesOn(pick)
      .then((l) => alive && setList(l))
      .catch((e) => alive && setError(String(e)))
    return () => {
      alive = false
    }
  }, [pick])

  useEffect(() => {
    const down = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose()
    }
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose()
    }
    window.addEventListener('mousedown', down, true)
    window.addEventListener('keydown', key, true)
    return () => {
      window.removeEventListener('mousedown', down, true)
      window.removeEventListener('keydown', key, true)
    }
  }, [onClose])

  const go = (key: string, wsId?: number) => {
    onClose()
    void switchHost(key, wsId)
  }
  const pickedHost = hosts.find((h) => h.key === pick)
  return (
    <div className="host-switcher" ref={ref}>
      <div className="hs-col hs-hosts">
        <div className="hs-title">컴퓨터</div>
        {hosts.map((h: HostInfo) => (
          <div key={h.key} data-host={h.key} className={`hs-row ${h.key === pick ? 'picked' : ''} ${h.key === HOST ? 'current' : ''}`} onMouseEnter={() => setPick(h.key)} onClick={() => go(h.key)}>
            <span className={`codicon codicon-${hostIcon(h)}`} />
            <span className="hs-label">{h.name}</span>
            {h.local && <span className="tree-badge">이 컴퓨터</span>}
            <HostDot h={h} />
            {(blocked[h.key] ?? 0) > 0 && h.key !== HOST && <span className="st-blocked">▲{blocked[h.key]}</span>}
            <span className="codicon codicon-chevron-right hs-arrow" />
          </div>
        ))}
        <div className="hs-row hs-add" onClick={() => (onClose(), openRemoteDialog('add'))}>
          <span className="codicon codicon-add" />
          <span className="hs-label">컴퓨터 추가…</span>
        </div>
      </div>
      <div className="hs-col hs-workspaces">
        <div className="hs-title">{pickedHost ? `${pickedHost.name}의 워크스페이스` : '워크스페이스'}</div>
        {error && <div className="hs-empty">{error.replace(/^Error: /, '')}</div>}
        {!error && !list && <div className="hs-empty">불러오는 중…</div>}
        {list && list.workspaces.length === 0 && <div className="hs-empty">열린 워크스페이스가 없습니다</div>}
        {list &&
          list.projects.map((p) => {
            const wss = list.workspaces.filter((w) => w.project_id === p.id)
            if (wss.length === 0) return null
            return (
              <div key={p.id}>
                <div className="hs-project">{p.name}</div>
                {wss.map((w) => (
                  <div key={w.id} className={`hs-row hs-ws ${pick === HOST && w.id === activeId ? 'current' : ''}`} title={w.path} onClick={() => go(pick, w.id)}>
                    <span className={`codicon codicon-${w.kind === 'worktree' ? 'git-branch' : 'folder'}`} />
                    <span className="hs-label">{w.name}</span>
                  </div>
                ))}
              </div>
            )
          })}
      </div>
    </div>
  )
}

function AttentionBell() {
  const sessions = useStore((s) => s.sessions)
  const blocked = sessions.filter((s) => s.status?.state === 'blocked').length
  const done = sessions.filter((s) => s.status?.state === 'done').length
  return (
    <button className={`bell ${blocked ? 'has-blocked' : ''}`} title={`다음 주의 대상 (${keyLabel('⌘⇧J')})`} onClick={() => void jumpToAttention()}>
      <span className={`codicon codicon-${blocked + done > 0 ? 'bell-dot' : 'bell'}`} />
      {blocked > 0 && <span className="st-blocked">▲{blocked}</span>}
      {done > 0 && <span className="st-done">◆{done}</span>}
    </button>
  )
}
