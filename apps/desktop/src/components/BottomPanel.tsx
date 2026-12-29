// 하단 패널: 워크스페이스 셸 터미널 (⌃` 토글)
import { useEffect, useState } from 'react'
import { rpc } from '../ipc'
import { activeWorkspace, useStore } from '../store'
import { bottomSessionOf, setBottomSession, whenLayoutLoaded } from '../dock'
import { TerminalView } from './TerminalView'
import type { SessionInfo } from '../proto/SessionInfo'
import { useLsp } from '../lsp'
import { openFile } from '../editors'
import { keyLabel } from '../platform'

export function BottomPanel() {
  const ws = useStore(activeWorkspace)
  const toggle = useStore((s) => s.togglePanel)
  const [sid, setSid] = useState<number | null>(null)
  const [tab, setTab] = useState<'terminal' | 'problems'>('terminal')
  const problems = useLsp((s) => s.problems)
  const all = Object.values(problems).flat().sort((a, b) => a.severity - b.severity || a.path.localeCompare(b.path) || a.line - b.line)

  useEffect(() => {
    if (!ws) return
    let cancelled = false
    // 저장된 하단 셸 id는 레이아웃 복원이 끝나야 알 수 있다. 먼저 확인하면 셸을 하나 더 띄운다.
    void whenLayoutLoaded(ws.id).then(() => {
      if (cancelled) return
      const existing = bottomSessionOf(ws.id)
      const alive = useStore.getState().sessions.find((s) => s.id === existing && s.exit_code == null)
      if (alive) {
        setSid(alive.id)
        return
      }
      void rpc<SessionInfo>('session.spawn', { workspace_id: ws.id, kind: 'shell', name: 'terminal', cols: 120, rows: 12 }).then((s) => {
        if (cancelled) return
        setBottomSession(ws.id, s.id)
        setSid(s.id)
        void useStore.getState().refresh()
      })
    })
    return () => {
      cancelled = true
    }
  }, [ws?.id])

  return (
    <div className="bottom-panel">
      <div className="panel-tabs">
        <span className={`panel-tab ${tab === 'terminal' ? 'active' : ''}`} onClick={() => setTab('terminal')}>
          TERMINAL
        </span>
        <span className={`panel-tab ${tab === 'problems' ? 'active' : ''}`} onClick={() => setTab('problems')}>
          PROBLEMS {all.length > 0 && <span className="tree-badge">{all.length}</span>}
        </span>
        <span className="spacer" />
        <button title={`닫기 (${keyLabel('⌘J')})`} onClick={() => toggle(false)}>
          <span className="codicon codicon-close" />
        </button>
      </div>
      <div className="panel-body" style={{ display: tab === 'terminal' ? 'block' : 'none' }}>
        {sid != null && <TerminalView key={sid} sessionId={sid} active={tab === 'terminal'} />}
      </div>
      {tab === 'problems' && (
        <div className="panel-body problems">
          {all.length === 0 && <div className="empty-hint">문제가 없습니다.</div>}
          {all.map((p, i) => (
            <div key={i} className="tree-row problem" onClick={() => void openFile(p.path, { line: p.line, col: p.col })}>
              <span className={`codicon codicon-${p.severity === 1 ? 'error st-exited' : p.severity === 2 ? 'warning st-blocked' : 'info'}`} />
              <span className="tree-label">{p.message}</span>
              <span className="tree-dim">
                {p.source ? `${p.source} · ` : ''}
                {ws ? p.path.replace(ws.path + '/', '') : p.path}:{p.line}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  )
}
