// Ports & Services 뷰: hfc.toml 서비스 감독(시작·정지·재시작·로그·열기), 배정 포트, 실행 명령 신뢰 승인
import { useCallback, useEffect, useState } from 'react'
import { onDaemonEvent, rpc } from '../ipc'
import { activeWorkspace, useStore } from '../store'
import { openSessionPanel } from '../dock'
import type { SessionInfo } from '../proto/SessionInfo'

interface Svc {
  name: string
  command: string
  state: 'stopped' | 'starting' | 'ready' | 'crashed'
  session_id: number | null
  exit_code: number | null
  url: string | null
}

const stateIcon: Record<Svc['state'], string> = {
  stopped: 'circle-large-outline st-idle',
  starting: 'loading codicon-modifier-spin st-working',
  ready: 'pass-filled st-done',
  crashed: 'error st-exited',
}

export function PortsView() {
  const ws = useStore(activeWorkspace)
  const [svcs, setSvcs] = useState<Svc[]>([])
  const [ports, setPorts] = useState<{ name: string; port: number }[]>([])
  const [trust, setTrust] = useState<{ trusted: boolean; hash: string; commands: string[] } | null>(null)

  const load = useCallback(async () => {
    if (!ws) return
    const [s, p, t] = await Promise.all([
      rpc<Svc[]>('service.list', { workspace_id: ws.id }).catch(() => []),
      rpc<{ name: string; port: number }[]>('ports.list', { workspace_id: ws.id }).catch(() => []),
      rpc<{ trusted: boolean; hash: string; commands: string[] }>('repo.trust_status', { workspace_id: ws.id }).catch(() => null),
    ])
    setSvcs(s)
    setPorts(p)
    setTrust(t)
  }, [ws?.id])

  useEffect(() => {
    void load()
    const un = onDaemonEvent((m) => {
      if (m.method === 'service.updated' || (m.method === 'session.exited' && m.params)) void load()
    })
    return () => void un.then((f) => f())
  }, [load])

  if (!ws) return <div className="empty-hint">열린 워크스페이스가 없습니다.</div>
  const act = (method: string, name: string) => void rpc(method, { workspace_id: ws.id, name }).then(load).catch((e) => useStore.getState().showToast(String(e)))
  const showLogs = (sid: number | null) => {
    const s = useStore.getState().sessions.find((x: SessionInfo) => x.id === sid)
    if (s) openSessionPanel(s)
  }

  return (
    <div className="ports-view">
      {trust && !trust.trusted && trust.commands.length > 0 && (
        <div className="trust-box">
          <div>
            <span className="codicon codicon-shield st-blocked" /> 이 레포의 <code>hfc.toml</code>이 실행할 명령입니다. 확인 후 승인하세요.
          </div>
          <ul>
            {trust.commands.map((c) => (
              <li key={c}>
                <code>{c}</code>
              </li>
            ))}
          </ul>
          <button className="btn small" onClick={() => void approveAndSetup(ws.id, trust.hash).then(load)}>
            신뢰하고 setup 실행
          </button>
        </div>
      )}
      <div className="section-title">서비스 {svcs.length}</div>
      {svcs.length === 0 && <div className="empty-hint">hfc.toml에 [services.*]가 없습니다.</div>}
      {svcs.map((s) => (
        <div key={s.name} className="svc-row">
          <div className="tree-row">
            <span className={`codicon codicon-${stateIcon[s.state]}`} />
            <span className="tree-label">{s.name}</span>
            <span className="tree-dim">
              {s.state}
              {s.exit_code != null && s.state === 'crashed' ? ` (exit ${s.exit_code})` : ''}
            </span>
            <span className="tree-actions always">
              {s.state === 'stopped' || s.state === 'crashed' ? (
                <button title="시작" onClick={() => act('service.start', s.name)}>
                  <span className="codicon codicon-play" />
                </button>
              ) : (
                <button title="정지" onClick={() => act('service.stop', s.name)}>
                  <span className="codicon codicon-debug-stop" />
                </button>
              )}
              <button title="재시작" onClick={() => act('service.restart', s.name)}>
                <span className="codicon codicon-debug-restart" />
              </button>
              <button title="로그" disabled={s.session_id == null} onClick={() => showLogs(s.session_id)}>
                <span className="codicon codicon-output" />
              </button>
              {s.url && (
                <button title={s.url} onClick={() => void rpc('os.open_url', { url: s.url })}>
                  <span className="codicon codicon-link-external" />
                </button>
              )}
            </span>
          </div>
          <div className="svc-cmd">{s.command}</div>
        </div>
      ))}
      <div className="section-title">
        포트 {ports.length}
        {trust?.trusted && (
          <button className="btn small" onClick={() => void rpc('workspace.setup', { workspace_id: ws.id }).catch((e) => useStore.getState().showToast(String(e)))}>
            setup 다시 실행
          </button>
        )}
      </div>
      {ports.map((p) => (
        <div key={p.name} className="tree-row">
          <span className="codicon codicon-plug" />
          <span className="tree-label">{p.name}</span>
          <span className="tree-dim">HFC_PORT_{p.name.toUpperCase()} = {p.port}</span>
        </div>
      ))}
    </div>
  )
}

/** hfc.toml 명령을 신뢰로 표시하고 setup을 실행한다 */
export async function approveAndSetup(workspaceId: number, hash: string) {
  await rpc('repo.trust', { workspace_id: workspaceId, hash })
  await rpc('workspace.setup', { workspace_id: workspaceId }).catch(() => {})
}

/** 새 워크스페이스를 만든 뒤: 승인되지 않은 실행 명령이 있으면 묻는다 */
export async function promptTrustIfNeeded(workspaceId: number) {
  const t = await rpc<{ trusted: boolean; hash: string; commands: string[] }>('repo.trust_status', { workspace_id: workspaceId }).catch(() => null)
  if (!t || t.trusted || t.commands.length === 0) return
  useStore.getState().openQuick({
    placeholder: 'hfc.toml이 명령을 실행하려 합니다 — 내용을 확인하세요',
    items: [
      { id: 'trust', label: '신뢰하고 실행', description: t.commands.join('  ·  '), icon: 'shield' },
      { id: 'no', label: '실행하지 않음', description: 'Ports & Services 뷰에서 나중에 승인할 수 있습니다', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id === 'trust') void approveAndSetup(workspaceId, t.hash)
    },
  })
}
