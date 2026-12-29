// 사이드바 맨 위 '컴퓨터' 목록: 이 컴퓨터와 연결한 다른 컴퓨터들. 누르면 그 컴퓨터의 워크스페이스로 바뀐다
import { useEffect, useState } from 'react'
import { HOST, newWindow, type HostInfo } from '../ipc'
import { useStore } from '../store'
import { openRemoteDialog, removeHost, serveStatus, setServe, startHosts, switchHost, useHosts } from '../hosts'
import { ContextMenu, type MenuItem } from './ContextMenu'

const stateLabel: Record<HostInfo['state'], string> = { idle: '연결 전', connected: '연결됨', reconnecting: '다시 연결하는 중…', error: '연결할 수 없음' }

export function hostIcon(h: HostInfo) {
  return h.local ? 'device-desktop' : 'remote'
}

/** 연결 상태 점: 연결됨(초록) · 다시 연결 중(노랑) · 오류(빨강) */
export function HostDot({ h }: { h: HostInfo }) {
  if (h.local) return null
  const icon = h.state === 'connected' ? 'circle-filled' : h.state === 'error' ? 'error' : h.state === 'reconnecting' ? 'sync~spin' : 'circle-outline'
  return <span className={`codicon codicon-${icon} host-dot ${h.state}`} title={h.error ?? stateLabel[h.state]} />
}

export function ComputersSection() {
  const hosts = useHosts((s) => s.hosts)
  const blocked = useHosts((s) => s.blocked)
  const here = useStore((s) => s.sessions.filter((x) => x.status?.state === 'blocked').length)
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)
  useEffect(() => startHosts(), [])

  const openMenu = async (e: React.MouseEvent, h: HostInfo) => {
    e.preventDefault()
    const { clientX: x, clientY: y } = e
    const items: MenuItem[] = [{ label: '새 창에서 열기', run: () => void newWindow(undefined, h.key) }, 'sep']
    if (h.local) {
      const st = await serveStatus().catch(() => null)
      items.push(
        { label: '연결 코드 만들기 (다른 컴퓨터에서 이 컴퓨터 추가)...', run: () => openRemoteDialog('serve', true) },
        { label: '원격 접속 설정...', run: () => openRemoteDialog('serve') },
      )
      if (st?.enabled) items.push({ label: '다른 컴퓨터의 접속 막기', run: () => void setServe(false).then(() => useStore.getState().showToast('다른 컴퓨터의 접속을 막았습니다')) })
    } else {
      items.push({ label: '목록에서 지우기...', run: () => void removeHost(h) })
    }
    setMenu({ x, y, items })
  }

  return (
    <div className="computers">
      <div className="section-title computers-title">
        <span>컴퓨터</span>
        <button className="computers-serve" title="이 컴퓨터 열어 주기 (접속 허용 · 연결 코드 · 등록된 기기)" onClick={() => openRemoteDialog('serve')}>
          <span className="codicon codicon-broadcast" />
        </button>
        <button className="computers-add" title="다른 컴퓨터 추가 (주소 + 연결 코드)" onClick={() => openRemoteDialog('add')}>
          <span className="codicon codicon-add" />
        </button>
      </div>
      {hosts.map((h) => {
        const n = h.key === HOST ? here : (blocked[h.key] ?? 0)
        return (
          <div
            key={h.key}
            data-host={h.key}
            className={`tree-row host-row ${h.key === HOST ? 'selected' : ''} ${h.state}`}
            title={h.local ? '이 컴퓨터' : `${h.addr} — ${h.error ?? stateLabel[h.state]}`}
            onClick={() => void switchHost(h.key)}
            onContextMenu={(e) => void openMenu(e, h)}
          >
            <span className={`codicon codicon-${hostIcon(h)}`} />
            <span className="tree-label">{h.name}</span>
            {h.local && <span className="tree-badge">이 컴퓨터</span>}
            <HostDot h={h} />
            {n > 0 && <span className="st-blocked host-blocked">▲{n}</span>}
          </div>
        )
      })}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
  )
}
