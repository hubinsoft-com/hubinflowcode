// 원격 접속 창: 다른 컴퓨터를 주소·연결 코드로 추가하고, 이 컴퓨터의 접속 허용·네트워크(Tailscale/LAN)·연결 코드·등록된 기기를 관리한다
import { useEffect, useRef, useState } from 'react'
import { copyText } from '../ipc'
import { useStore } from '../store'
import { addHost, closeRemoteDialog, makePairCode, revokeDevice, serveStatus, setServe, useHosts, type PairInfo, type RemoteTab, type ServeStatus } from '../hosts'

const PAIR_TTL = 5 * 60
/** "주소 코드"를 한 번에 붙여 넣었을 때 나눈다 */
const COMBINED = /^\s*(\S+)\s+([A-Z0-9]{4}(?:-[A-Z0-9]{4}){5})\s*$/i

export function RemoteDialog() {
  const dialog = useHosts((s) => s.dialog)
  useEffect(() => {
    if (!dialog) return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && closeRemoteDialog()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [dialog])
  if (!dialog) return null
  const tab = (t: RemoteTab, label: string) => (
    <button className={`rd-tab ${dialog.tab === t ? 'active' : ''}`} data-tab={t} onClick={() => useHosts.setState({ dialog: { tab: t } })}>
      {label}
    </button>
  )
  return (
    <div className="modal-backdrop" onMouseDown={closeRemoteDialog}>
      <div className="modal remote-dialog" onMouseDown={(e) => e.stopPropagation()}>
        <div className="rd-head">
          {tab('add', '다른 컴퓨터 추가')}
          {tab('serve', '이 컴퓨터 열어 주기')}
          <button className="rd-close" title="닫기 (Esc)" onClick={closeRemoteDialog}>
            <span className="codicon codicon-close" />
          </button>
        </div>
        {dialog.tab === 'add' ? <AddTab /> : <ServeTab pairNow={!!dialog.pair} />}
      </div>
    </div>
  )
}

function AddTab() {
  const [addr, setAddr] = useState('')
  const [code, setCode] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const addrRef = useRef<HTMLInputElement>(null)
  useEffect(() => addrRef.current?.focus(), [])

  const submit = async () => {
    if (!addr.trim() || !code.trim() || busy) return
    setBusy(true)
    setError(null)
    try {
      await addHost(addr, code)
      closeRemoteDialog()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
      setBusy(false)
    }
  }
  const onEnter = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' && !e.nativeEvent.isComposing) void submit()
  }

  return (
    <div className="rd-body rd-add">
      <p className="rd-hint">
        추가할 컴퓨터에서 <b>원격 접속 → 이 컴퓨터 열어 주기 → 연결 코드 만들기</b>를 누르면(또는 <code>hfc serve pair</code>) 주소와 코드가 나옵니다. 같은 공유기·사내망이면 LAN 주소(192.168.x.x 등), 밖에 있으면 Tailscale 주소(100.x.x.x)를 넣으세요.
      </p>
      <label className="rd-field">
        <span>주소</span>
        <input
          ref={addrRef}
          className="rd-addr"
          value={addr}
          placeholder="192.168.0.10 또는 100.x.x.x (포트를 생략하면 47600)"
          spellCheck={false}
          onChange={(e) => setAddr(e.target.value)}
          onPaste={(e) => {
            const m = COMBINED.exec(e.clipboardData.getData('text'))
            if (!m) return
            e.preventDefault()
            setAddr(m[1])
            setCode(m[2].toUpperCase())
          }}
          onKeyDown={onEnter}
        />
      </label>
      <label className="rd-field">
        <span>연결 코드</span>
        <input
          className="rd-code-input"
          value={code}
          placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"
          spellCheck={false}
          onChange={(e) => setCode(e.target.value.toUpperCase())}
          onKeyDown={onEnter}
        />
      </label>
      {error && <div className="rd-error">{error}</div>}
      <div className="rd-actions">
        <button className="btn rd-submit" disabled={busy || !addr.trim() || !code.trim()} onClick={() => void submit()}>
          {busy ? '연결하는 중…' : '추가'}
        </button>
      </div>
    </div>
  )
}

function ago(t: number | null) {
  if (!t) return '접속 기록 없음'
  const s = Math.max(0, Date.now() / 1000 - t)
  if (s < 60) return '방금 접속'
  if (s < 3600) return `${Math.floor(s / 60)}분 전 접속`
  if (s < 86400) return `${Math.floor(s / 3600)}시간 전 접속`
  return `${Math.floor(s / 86400)}일 전 접속`
}

function ServeTab({ pairNow }: { pairNow: boolean }) {
  const [st, setSt] = useState<ServeStatus | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [pair, setPair] = useState<(PairInfo & { until: number; known: string[] }) | null>(null)
  const [now, setNow] = useState(Date.now())
  const toast = useStore((s) => s.showToast)

  const reload = () =>
    serveStatus()
      .then(setSt)
      .catch((e) => setError(String(e)))
  // 접속 중인 기기·연결 코드 사용 여부를 따라간다
  useEffect(() => {
    void reload()
    const t = window.setInterval(() => (setNow(Date.now()), void reload()), 1000)
    return () => window.clearInterval(t)
  }, [])

  const run = async (f: () => Promise<void>) => {
    setBusy(true)
    setError(null)
    try {
      await f()
    } catch (e) {
      setError(String(e).replace(/^Error: /, ''))
    }
    setBusy(false)
  }
  const toggle = (on: boolean, lan?: boolean) =>
    run(async () => {
      setSt(await setServe(on, lan))
      if (!on) setPair(null)
    })
  const newCode = () =>
    run(async () => {
      let s = st ?? (await serveStatus())
      if (!s.enabled) s = await setServe(true)
      setSt(s)
      if (!s.listening) throw new Error(s.error ?? '아직 열리지 않았습니다')
      const p = await makePairCode()
      setPair({ ...p, until: Date.now() + PAIR_TTL * 1000, known: s.devices.map((d) => d.fingerprint) })
      void reload()
    })
  const started = useRef(false)
  useEffect(() => {
    if (pairNow && !started.current) {
      started.current = true
      void newCode()
    }
  }, [pairNow])

  const copy = (text: string) => {
    void copyText(text)
    toast(`복사했습니다: ${text}`)
  }
  const revoke = (d: ServeStatus['devices'][number]) =>
    window.confirm(`${d.name}의 등록을 해제할까요? 지금 접속 중이면 끊기고, 다시 쓰려면 새 연결 코드가 필요합니다.`) &&
    void run(async () => {
      await revokeDevice(d.fingerprint)
      await reload()
    })

  const left = pair ? Math.max(0, Math.round((pair.until - now) / 1000)) : 0
  // 코드를 만든 뒤 새로 생긴 기기 = 그 코드로 등록한 기기. 그 밖에 코드가 사라졌으면 틀린 시도로 버려진 것
  const joined = pair && st?.devices.find((d) => !pair.known.includes(d.fingerprint))
  const used = !!joined || (!!pair && !!st && !st.pairing && left > 0)
  const status = !st ? '확인하는 중…' : !st.enabled ? '꺼져 있음' : st.listening ? `열려 있음 · ${st.addrs[0] ?? st.listening}` : `열지 못함: ${st.error ?? '여는 중…'}`

  return (
    <div className="rd-body rd-serve">
      <label className="rd-check">
        <input type="checkbox" className="rd-enable" checked={!!st?.enabled} disabled={busy || !st} onChange={(e) => void toggle(e.target.checked)} />
        <span>다른 컴퓨터가 이 컴퓨터에 접속하도록 허용</span>
      </label>
      <div className={`rd-status ${st?.listening ? 'ok' : st?.enabled ? 'bad' : ''}`}>{status}</div>
      <div className="rd-net">
        <label>
          <input type="radio" name="rd-net" className="rd-net-ts" checked={!!st && !st.lan} disabled={busy || !st} onChange={() => void toggle(st?.enabled ?? false, false)} />
          <span>Tailscale만</span>
          <small>어디서든, Tailscale로 묶인 컴퓨터만</small>
        </label>
        <label>
          <input type="radio" name="rd-net" className="rd-net-lan" checked={!!st?.lan} disabled={busy || !st} onChange={() => void toggle(st?.enabled ?? false, true)} />
          <span>같은 네트워크(LAN)도</span>
          <small>같은 공유기·사내망의 컴퓨터. 공인 IP에서 온 접속은 받지 않습니다</small>
        </label>
      </div>

      <div className="rd-section">
        <div className="rd-section-title">
          <span>연결 코드</span>
          <button className="btn small rd-pair" disabled={busy} onClick={() => void newCode()}>
            {pair ? '새 코드 만들기' : '연결 코드 만들기'}
          </button>
        </div>
        {pair && (
          <div className={`rd-pairbox ${left === 0 || used ? 'dim' : ''}`}>
            <p className="rd-hint">다른 컴퓨터의 hfc에서 원격 접속 → 다른 컴퓨터 추가에 넣으세요. 5분 안에 한 번만 쓸 수 있습니다.</p>
            <div className="rd-kv">
              <span>주소</span>
              <code className="rd-pair-addr">{pair.addr}</code>
              <button title="복사" onClick={() => copy(pair.addr)}>
                <span className="codicon codicon-copy" />
              </button>
            </div>
            <div className="rd-kv">
              <span>연결 코드</span>
              <code className="rd-pair-code">{pair.code}</code>
              <button title="복사" onClick={() => copy(pair.code)}>
                <span className="codicon codicon-copy" />
              </button>
            </div>
            {pair.addrs.length > 1 && (
              <div className="rd-other">
                다른 주소 (안 되면) ·{' '}
                {pair.addrs.slice(1).map((a) => (
                  <code key={a} onClick={() => copy(a)} title="복사">
                    {a}
                  </code>
                ))}
              </div>
            )}
            <div className="rd-pair-foot">
              <span className="rd-left">{joined ? `${joined.name}을(를) 등록했습니다` : used ? '틀린 시도가 많아 코드를 버렸습니다. 새 코드를 만드세요' : left > 0 ? `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')} 남음` : '만료되었습니다. 새 코드를 만드세요'}</span>
              <button className="btn small secondary" onClick={() => copy(`${pair.addr} ${pair.code}`)}>
                주소와 코드 함께 복사
              </button>
            </div>
          </div>
        )}
      </div>

      <div className="rd-section">
        <div className="rd-section-title">
          <span>등록된 기기</span>
        </div>
        {st && st.devices.length === 0 && <div className="rd-empty">아직 없습니다</div>}
        {st?.devices.map((d) => (
          <div key={d.fingerprint} className="rd-device" data-fp={d.fingerprint}>
            <span className="codicon codicon-device-desktop" />
            <span className="rd-dev-name">{d.name}</span>
            <span className="rd-dev-fp" title={d.fingerprint}>
              {d.fingerprint.slice(0, 8)}
            </span>
            <span className={`rd-dev-seen ${d.connections ? 'on' : ''}`}>{d.connections ? '접속 중' : ago(d.last_seen)}</span>
            <button className="btn small secondary rd-revoke" disabled={busy} onClick={() => revoke(d)}>
              해제
            </button>
          </div>
        ))}
      </div>
      {error && <div className="rd-error">{error}</div>}
    </div>
  )
}
