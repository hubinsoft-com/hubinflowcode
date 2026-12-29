// 상태 표시줄: 브랜치, 세션 요약, 연결 상태
import { activeWorkspace, useStore } from '../store'
import { useLsp } from '../lsp'
import { useEffect, useState } from 'react'
import { onDaemonEvent, rpc } from '../ipc'

export function StatusBar() {
  const ws = useStore(activeWorkspace)
  const sessions = useStore((s) => s.sessions)
  const connected = useStore((s) => s.connected)
  const mine = sessions.filter((s) => s.workspace_id === ws?.id && s.exit_code == null)
  const agents = mine.filter((s) => s.kind === 'agent' || s.status).length
  const blocked = sessions.filter((s) => s.status?.state === 'blocked').length
  const working = sessions.filter((s) => s.status?.state === 'working').length
  return (
    <div className="statusbar">
      {ws?.branch && (
        <span className="status-item">
          <span className="codicon codicon-git-branch" /> {ws.branch}
        </span>
      )}
      <span className="status-item">
        <span className="codicon codicon-hubot" /> {agents} agents · {mine.length - agents} terminals
      </span>
      {blocked > 0 && <span className="status-item st-blocked">▲ {blocked} 입력 필요</span>}
      {working > 0 && <span className="status-item">⟳ {working} 작업 중</span>}
      <PortsStatus wsId={ws?.id} />
      <span className="spacer" />
      <UsageStatus />
      <LspStatus root={ws?.path} />
      <span className="status-item">{connected ? 'hfcd ●' : 'hfcd ○'}</span>
      <span className="status-item">HubInFlowCode 0.1</span>
    </div>
  )
}

function LspStatus({ root }: { root?: string }) {
  const servers = useLsp((s) => s.servers)
  const problems = useLsp((s) => s.problems)
  const all = Object.values(problems).flat()
  const errors = all.filter((p) => p.severity === 1).length
  const warns = all.filter((p) => p.severity === 2).length
  const mine = Object.entries(servers).filter(([k]) => root && k.startsWith(root + '|'))
  return (
    <>
      <span className="status-item" title="Problems" onClick={() => useStore.getState().togglePanel(true)}>
        <span className="codicon codicon-error" /> {errors} <span className="codicon codicon-warning" /> {warns}
      </span>
      {mine.map(([k, v]) => (
        <span key={k} className="status-item" title={k}>
          {v}
        </span>
      ))}
    </>
  )
}

function PortsStatus({ wsId }: { wsId?: number }) {
  const [ports, setPorts] = useState<{ name: string; port: number }[]>([])
  useEffect(() => {
    if (wsId == null) return setPorts([])
    const load = () => void rpc<{ name: string; port: number }[]>('ports.list', { workspace_id: wsId }).then(setPorts).catch(() => {})
    load()
    const un = onDaemonEvent((m) => (m.method === 'service.updated' || m.method === 'session.created') && load())
    return () => void un.then((f) => f())
  }, [wsId])
  if (ports.length === 0) return null
  return (
    <span className="status-item" title="배정된 포트 (Ports & Services)" onClick={() => useStore.getState().setView('ports')}>
      <span className="codicon codicon-plug" /> {ports.map((p) => `${p.name}:${p.port}`).join(' ')}
    </span>
  )
}

interface UsageWindow {
  label: string
  percent: number
  resets_at: number | null
}
interface UsageProvider {
  id: string
  label: string
  plan: string | null
  windows: UsageWindow[]
  error: string | null
}

function untilText(ms: number) {
  const m = Math.max(0, Math.round((ms - Date.now()) / 60000))
  if (m < 60) return `${m}분`
  if (m < 48 * 60) return `${Math.floor(m / 60)}시간 ${m % 60}분`
  return `${Math.floor(m / 1440)}일 ${Math.floor((m % 1440) / 60)}시간`
}

// Claude·ChatGPT 요금제 한도 사용률 (가장 많이 쓴 창의 %). 마우스를 올리면 창별 수치와 재설정까지 남은 시간
function UsageStatus() {
  const [list, setList] = useState<UsageProvider[]>([])
  const load = (force = false) => void rpc<{ providers: UsageProvider[] }>('usage.get', { force }).then((r) => setList(r.providers)).catch(() => {})
  useEffect(() => {
    load()
    const t = setInterval(() => load(), 5 * 60 * 1000)
    return () => clearInterval(t)
  }, [])
  return (
    <>
      {list.map((p) => {
        const top = p.windows.reduce<UsageWindow | null>((a, w) => (a && a.percent >= w.percent ? a : w), null)
        const pct = top ? Math.round(top.percent) : null
        const lines = [
          `${p.label}${p.plan ? ` (${p.plan})` : ''} 요금제 한도`,
          ...p.windows.map((w) => `${w.label} ${Math.round(w.percent)}%${w.resets_at ? ` · ${untilText(w.resets_at)} 후 재설정` : ''}`),
          ...(p.error ? [p.error] : []),
          '클릭하면 새로 고침',
        ]
        const level = pct == null ? '' : pct >= 90 ? 'usage-crit' : pct >= 75 ? 'usage-warn' : ''
        return (
          <span key={p.id} className={`status-item usage ${level}`} data-usage={p.id} title={lines.join('\n')} onClick={() => load(true)}>
            {p.label} {p.error ? '!' : pct == null ? '–' : `${pct}%`}
          </span>
        )
      })}
    </>
  )
}
