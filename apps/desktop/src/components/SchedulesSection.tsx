// 스케줄·하트비트 목록 (Workspaces 뷰 아래): 일시정지·재개·지금 실행·삭제
import { useEffect, useState } from 'react'
import { onDaemonEvent, rpc } from '../ipc'
import { useStore } from '../store'

interface Sched {
  id: number
  kind: 'schedule' | 'heartbeat'
  cron: string
  prompt: string
  profile: string | null
  session_id: number | null
  enabled: boolean
  runs: number
  next_run: number
  last_result: string | null
}

export function SchedulesSection() {
  const [list, setList] = useState<Sched[]>([])
  useEffect(() => {
    const load = () => void rpc<Sched[]>('schedule.list').then(setList).catch(() => {})
    load()
    const un = onDaemonEvent((m) => m.method === 'schedule.updated' && load())
    return () => void un.then((f) => f())
  }, [])
  if (list.length === 0) return null
  const act = (method: string, params: object) => void rpc(method, params).catch((e) => useStore.getState().showToast(String(e)))
  return (
    <div className="sched-box">
      <div className="section-title">스케줄 {list.length}</div>
      {list.map((s) => (
        <div key={s.id} className={`tree-row file ${s.enabled ? '' : 'ignored'}`} title={`${s.prompt}\n마지막: ${s.last_result ?? '-'}`}>
          <span className={`codicon codicon-${s.kind === 'heartbeat' ? 'pulse' : 'calendar'}`} />
          <span className="tree-label">{s.kind === 'heartbeat' ? `세션 ${s.session_id}` : s.profile}</span>
          <span className="tree-dim">
            {s.cron} · {s.enabled ? `다음 ${new Date(s.next_run * 1000).toLocaleTimeString()}` : '일시정지'}
          </span>
          <span className="tree-actions">
            <button title={s.enabled ? '일시정지' : '재개'} onClick={() => act('schedule.enable', { id: s.id, enabled: !s.enabled })}>
              <span className={`codicon codicon-${s.enabled ? 'debug-pause' : 'play'}`} />
            </button>
            <button title="지금 실행" onClick={() => act('schedule.run', { id: s.id })}>
              <span className="codicon codicon-run-all" />
            </button>
            <button title="삭제" onClick={() => act('schedule.remove', { id: s.id })}>
              <span className="codicon codicon-trash" />
            </button>
          </span>
        </div>
      ))}
    </div>
  )
}
