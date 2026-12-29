// 활성 프로세스 (Workspaces 뷰 아래): 에이전트가 실행 중인 명령과 연 포트. 포트를 누르면 브라우저, 줄을 누르면 그 에이전트 탭, 종료 버튼으로 그 명령만 끝낸다
import { useEffect, useState } from 'react'
import { rpc } from '../ipc'
import { useStore } from '../store'
import { openSessionPanel, whenLayoutLoaded } from '../dock'

interface AgentTask {
  session_id: number
  pid: number
  command: string
  elapsed_secs: number
  ports: number[]
}

function elapsed(s: number) {
  if (s < 60) return `${s}초`
  if (s < 3600) return `${Math.floor(s / 60)}분`
  return `${Math.floor(s / 3600)}시간 ${Math.floor((s % 3600) / 60)}분`
}

export function ActiveProcesses() {
  const [tasks, setTasks] = useState<AgentTask[]>([])
  const sessions = useStore((s) => s.sessions)
  const workspaces = useStore((s) => s.workspaces)
  useEffect(() => {
    let live = true
    const load = () => void rpc<AgentTask[]>('agent.tasks').then((t) => live && setTasks(t)).catch(() => {})
    load()
    // 사이드바에 Workspaces가 보이는 동안만 3초마다
    const t = setInterval(load, 3000)
    return () => {
      live = false
      clearInterval(t)
    }
  }, [])
  const open = (sid: number) => {
    const s = sessions.find((x) => x.id === sid)
    if (!s) return
    if (s.workspace_id == null) return openSessionPanel(s)
    useStore.getState().setActiveWorkspace(s.workspace_id)
    void whenLayoutLoaded(s.workspace_id).then(() => openSessionPanel(s))
  }
  // 명령과 그 하위 프로세스만 끝낸다 (에이전트 세션은 그대로). 줄은 바로 지우고, 남아 있으면 다음 조회 때 다시 나타난다
  const kill = (pid: number) =>
    void rpc('agent.task_kill', { pid })
      .then(() => setTasks((ts) => ts.filter((x) => x.pid !== pid)))
      .catch((e) => useStore.getState().showToast(String(e)))
  return (
    <div className="sched-box procs-box">
      <div className="section-title">활성 프로세스 {tasks.length || ''}</div>
      {tasks.length === 0 && <div className="procs-empty">에이전트가 실행 중인 명령이 없습니다</div>}
      {tasks.map((t) => {
        const s = sessions.find((x) => x.id === t.session_id)
        const ws = workspaces.find((w) => w.id === s?.workspace_id)
        const who = [s?.name, ws?.name].filter(Boolean).join(' · ')
        return (
          <div
            key={t.pid}
            className="tree-row file proc-row"
            data-pid={t.pid}
            title={`${t.command}\n${who} · pid ${t.pid} · ${elapsed(t.elapsed_secs)}째 실행 중`}
            onClick={() => open(t.session_id)}
          >
            <span className="codicon codicon-terminal" />
            <span className="tree-label">{t.command}</span>
            {t.ports.map((p) => (
              <button
                key={p}
                className="proc-port"
                title={`http://localhost:${p} 열기`}
                onClick={(e) => {
                  e.stopPropagation()
                  void rpc('os.open_url', { url: `http://localhost:${p}` })
                }}
              >
                :{p}
              </button>
            ))}
            <span className="tree-dim">{who}</span>
            <span className="tree-actions">
              <button
                title="종료 (하위 프로세스 포함)"
                onClick={(e) => {
                  e.stopPropagation()
                  kill(t.pid)
                }}
              >
                <span className="codicon codicon-debug-stop" />
              </button>
            </span>
          </div>
        )
      })}
    </div>
  )
}
