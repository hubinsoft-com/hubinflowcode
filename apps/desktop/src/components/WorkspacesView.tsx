// Workspaces 뷰 (Herdr식 사이드바): 프로젝트 → 워크스페이스 → 세션
import { useStore } from '../store'
import { archiveWorkspace, closeSession, newWorktree, openFolder, pickAgent, removeProject, renameProject, renameWorkspace } from '../commands'
import { openSessionPanel, whenLayoutLoaded } from '../dock'
import type { SessionInfo } from '../proto/SessionInfo'
import { StatusIcon, worstState } from '../status'
import { useEffect, useState } from 'react'
import { SchedulesSection } from './SchedulesSection'
import { ActiveProcesses } from './ActiveProcesses'
import { ContextMenu, type MenuItem } from './ContextMenu'
import { EditBox } from './ExplorerView'
import { onDaemonEvent, rpc } from '../ipc'

function sessionIcon(s: SessionInfo) {
  if (s.exit_code != null) return 'circle-slash'
  return s.kind === 'agent' ? 'hubot' : s.kind === 'service' ? 'server-process' : 'terminal'
}

export function WorkspacesView() {
  const { projects, workspaces, sessions, activeWorkspaceId, setActiveWorkspace } = useStore()
  const resumable = useResumable()
  // 워크스페이스가 없거나(아카이브 등) 알 수 없는 것만 맨 위에 모은다. 나머지는 각 워크스페이스 아래에 보인다
  const orphans = resumable.filter((r) => !workspaces.some((w) => w.id === r.workspace_id))
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)
  const [renaming, setRenaming] = useState<number | null>(null)
  const [renamingProject, setRenamingProject] = useState<number | null>(null)
  const openSession = (s: SessionInfo, wsId: number) => {
    if (wsId !== activeWorkspaceId) setActiveWorkspace(wsId)
    void whenLayoutLoaded(wsId).then(() => openSessionPanel(s))
  }
  if (projects.length === 0) {
    return (
      <div className="empty-hint">
        열린 프로젝트가 없습니다.
        <button className="btn" onClick={() => void openFolder()}>
          폴더 열기
        </button>
      </div>
    )
  }
  return (
    <div className="tree">
      {orphans.length > 0 && (
        <div className="resume-box">
          <div className="section-title">중단된 에이전트 {orphans.length}</div>
          {orphans.map((r) => (
            <ResumeRow key={r.id} r={r} />
          ))}
        </div>
      )}
      {projects.map((p) => (
        <div key={p.id}>
          <div
            className="tree-row project"
            title={p.root}
            onContextMenu={(e) => {
              e.preventDefault()
              setMenu({
                x: e.clientX,
                y: e.clientY,
                items: [
                  { label: '이름 바꾸기...', run: () => setRenamingProject(p.id) },
                  ...(p.kind === 'git' ? [{ label: '새 worktree...', run: () => newWorktree(p.id) }] : []),
                  'sep',
                  { label: '삭제...', run: () => removeProject(p.id) },
                ],
              })
            }}
          >
            <span className="codicon codicon-repo" />
            {renamingProject === p.id ? (
              <EditBox
                initial={p.name}
                selectStem={false}
                validate={(n) => (n.length > 100 ? '이름은 100자 이하여야 합니다' : null)}
                onDone={(name) => {
                  setRenamingProject(null)
                  if (name) void renameProject(p.id, name)
                }}
              />
            ) : (
              <span className="tree-label" onDoubleClick={() => setRenamingProject(p.id)}>
                {p.name}
              </span>
            )}
            <StatusIcon state={worstState(sessions.filter((s) => workspaces.some((w) => w.project_id === p.id && w.id === s.workspace_id)))} />
            <span className="tree-actions">
              {p.kind === 'git' && (
                <button title="새 worktree" onClick={() => newWorktree(p.id)}>
                  <span className="codicon codicon-add" />
                </button>
              )}
            </span>
          </div>
          {workspaces
            .filter((w) => w.project_id === p.id)
            .map((w) => {
              const ss = sessions.filter((s) => s.workspace_id === w.id)
              const active = w.id === activeWorkspaceId
              return (
                <div key={w.id} className={`ws-group ${active ? 'active' : ''}`}>
                  <div
                    className={`tree-row ws ${active ? 'selected' : ''}`}
                    onClick={() => setActiveWorkspace(w.id)}
                    onContextMenu={(e) => {
                      e.preventDefault()
                      setMenu({
                        x: e.clientX,
                        y: e.clientY,
                        items: [
                          { label: '이름 바꾸기...', run: () => setRenaming(w.id) },
                          { label: '새 에이전트', run: () => (setActiveWorkspace(w.id), pickAgent()) },
                          ...(w.kind === 'worktree' ? (['sep', { label: '아카이브...', run: () => archiveWorkspace(w) }] as MenuItem[]) : []),
                        ],
                      })
                    }}
                    title={w.path}
                  >
                    <span className={`codicon codicon-${w.kind === 'worktree' ? 'git-branch' : 'folder'}`} />
                    {renaming === w.id ? (
                      <EditBox
                        initial={w.name}
                        selectStem={false}
                        validate={(n) => (n.length > 100 ? '이름은 100자 이하여야 합니다' : null)}
                        onDone={(name) => {
                          setRenaming(null)
                          if (name) void renameWorkspace(w.id, name)
                        }}
                      />
                    ) : (
                      <span
                        className="tree-label"
                        onDoubleClick={(e) => {
                          e.stopPropagation()
                          setRenaming(w.id)
                        }}
                      >
                        {w.name}
                      </span>
                    )}
                    {w.kind === 'local' && <span className="tree-badge">local</span>}
                    <StatusIcon state={worstState(ss)} />
                    <span className="tree-actions">
                      <button
                        title="새 에이전트"
                        onClick={(e) => {
                          e.stopPropagation()
                          setActiveWorkspace(w.id)
                          pickAgent()
                        }}
                      >
                        <span className="codicon codicon-hubot" />
                      </button>
                      {w.kind === 'worktree' && (
                        <button
                          title="아카이브"
                          onClick={(e) => {
                            e.stopPropagation()
                            archiveWorkspace(w)
                          }}
                        >
                          <span className="codicon codicon-archive" />
                        </button>
                      )}
                    </span>
                  </div>
                  {ss.map((s) => (
                    <div
                      key={s.id}
                      className={`tree-row session ${s.exit_code != null ? 'dead' : ''}`}
                      onClick={() => openSession(s, w.id)}
                      onContextMenu={(e) => {
                        e.preventDefault()
                        e.stopPropagation()
                        setMenu({
                          x: e.clientX,
                          y: e.clientY,
                          items: [
                            { label: '열기', run: () => openSession(s, w.id) },
                            { label: s.exit_code != null ? '목록에서 지우기' : '닫기 (프로세스 종료)', run: () => closeSession(s.id) },
                          ],
                        })
                      }}
                    >
                      {s.status ? <StatusIcon state={s.status.state} title={s.status.detail ?? undefined} /> : <span className={`codicon codicon-${sessionIcon(s)}`} />}
                      <span className="tree-label">{s.name}</span>
                      <span className="tree-dim">{s.status ? `${s.status.source}` : s.title ?? ''}</span>
                      <span className="tree-actions">
                        <button
                          title={s.exit_code != null ? '목록에서 지우기' : '닫기 (프로세스 종료)'}
                          onClick={(e) => {
                            e.stopPropagation()
                            closeSession(s.id)
                          }}
                        >
                          <span className="codicon codicon-close" />
                        </button>
                      </span>
                    </div>
                  ))}
                  {resumable
                    .filter((r) => r.workspace_id === w.id)
                    .map((r) => (
                      <ResumeRow key={`r${r.id}`} r={r} />
                    ))}
                </div>
              )
            })}
        </div>
      ))}
      <ActiveProcesses />
      <SchedulesSection />
      {menu && (
        <ContextMenu x={menu.x} y={menu.y} onClose={() => setMenu(null)} items={menu.items} />
      )}
    </div>
  )
}

// 데몬이 꺼질 때 떠 있던 에이전트 한 줄: 재개(대화 이어 가기) 또는 무시
function ResumeRow({ r }: { r: Resumable }) {
  const resume = () =>
    void rpc<SessionInfo>('session.resume', { id: r.id }).then(async (s) => {
      await useStore.getState().refresh()
      if (s.workspace_id == null) return openSessionPanel(s)
      useStore.getState().setActiveWorkspace(s.workspace_id)
      // 레이아웃 복원이 끝난 뒤에 열어야 복원이 탭을 지우지 않는다
      await whenLayoutLoaded(s.workspace_id)
      openSessionPanel(s)
    })
  return (
    <div className="tree-row session resumable" title={`${r.cwd}\n더블클릭하면 재개합니다`} onDoubleClick={resume}>
      <span className="codicon codicon-debug-pause st-blocked" />
      <span className="tree-label">{r.name}</span>
      <span className="tree-dim">중단됨</span>
      <span className="tree-actions always">
        <button title={r.agent_session_id ? `대화 재개 (${r.agent_session_id})` : '새로 시작'} onClick={resume}>
          <span className="codicon codicon-debug-continue" />
        </button>
        <button title="무시" onClick={() => void rpc('session.dismiss', { id: r.id })}>
          <span className="codicon codicon-close" />
        </button>
      </span>
    </div>
  )
}

interface Resumable {
  id: number
  workspace_id: number | null
  name: string
  cwd: string
  agent_session_id: string | null
}

function useResumable() {
  const [list, setList] = useState<Resumable[]>([])
  useEffect(() => {
    const load = () => void rpc<Resumable[]>('session.resumable').then(setList).catch(() => {})
    load()
    const un = onDaemonEvent((m) => m.method === 'session.updated' && load())
    return () => void un.then((f) => f())
  }, [])
  return list
}
