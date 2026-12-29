// Extensions 뷰: Open VSX에서 VS Code 확장 검색·설치·제거, 설치한 확장의 색 테마·파일 아이콘 테마·스니펫 적용
import { useEffect, useState } from 'react'
import { rpc } from '../ipc'
import { useStore } from '../store'
import { applyColorTheme, installExt, setIconTheme, uninstallExt, useExt, useIcons, type Installed, type SearchItem } from '../extensions'
import { ContextMenu, type MenuItem } from './ContextMenu'

const categories = [
  { id: 'Themes', label: '테마' },
  { id: 'Snippets', label: '스니펫' },
  { id: '', label: '전체' },
]

const fmt = (n: number | null) => (n == null ? '' : n >= 1e6 ? `${(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${Math.round(n / 1e3)}K` : String(n))

function Summary({ e }: { e: Installed }) {
  const parts = [
    e.themes.length ? `색 테마 ${e.themes.length}` : '',
    e.icon_themes.length ? `아이콘 테마 ${e.icon_themes.length}` : '',
    e.snippets.length ? `스니펫 (${[...new Set(e.snippets.map((s) => s.label))].join(', ')})` : '',
  ].filter(Boolean)
  return <div className="ext-sub">{parts.join(' · ')}</div>
}

export function ExtensionsView() {
  const { installed, busy, refresh } = useExt()
  const activeIcon = useIcons((s) => s.active)
  const [query, setQuery] = useState('')
  const [cat, setCat] = useState('Themes')
  const [results, setResults] = useState<SearchItem[]>([])
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)

  useEffect(() => void refresh(), [])
  useEffect(() => {
    let stale = false
    const t = window.setTimeout(async () => {
      setLoading(true)
      setError(null)
      try {
        const r = await rpc<{ total: number; extensions: SearchItem[] }>('ext.search', { query, category: cat, size: 40 })
        if (!stale) {
          setResults(r.extensions)
          setTotal(r.total)
        }
      } catch (e) {
        if (!stale) {
          setResults([])
          setError(String(e))
        }
      } finally {
        if (!stale) setLoading(false)
      }
    }, 300)
    return () => {
      stale = true
      window.clearTimeout(t)
    }
  }, [query, cat])

  const byId = new Map(installed.map((e) => [e.id, e]))
  const pick = (items: { label: string; run: () => void }[], x: number, y: number) =>
    items.length === 1 ? items[0].run() : setMenu({ x, y, items: items.map((i) => ({ label: i.label, run: i.run })) })
  const toast = (m: string) => useStore.getState().showToast(m)

  return (
    <div className="ext-view">
      <div className="ext-search">
        <input className="ext-input" placeholder="Open VSX에서 확장 검색" value={query} onChange={(e) => setQuery(e.target.value)} />
        <div className="segmented">
          {categories.map((c) => (
            <button key={c.id} className={cat === c.id ? 'on' : ''} onClick={() => setCat(c.id)}>
              {c.label}
            </button>
          ))}
        </div>
      </div>

      <div className="section-title">설치됨 {installed.length}</div>
      {installed.length === 0 && <div className="ext-hint">아직 설치한 확장이 없습니다.</div>}
      {installed.map((e) => (
        <div key={e.id} className="ext-item installed" title={e.description}>
          <div className="ext-main">
            <div className="ext-name">
              {e.display_name} <span className="ext-ver">v{e.version}</span>
            </div>
            <Summary e={e} />
            {e.has_code && <div className="ext-warn">코드로 동작하는 기능은 이 앱에서 실행되지 않습니다</div>}
          </div>
          <div className="ext-actions">
            {e.themes.length > 0 && (
              <button
                className="btn small"
                onClick={(ev) => pick(e.themes.map((t) => ({ label: t.label, run: () => void applyColorTheme(t, e.id).catch((err) => toast(`테마 적용 실패: ${err}`)) })), ev.clientX, ev.clientY)}
              >
                색 테마
              </button>
            )}
            {e.icon_themes.length > 0 && (
              <button
                className={`btn small ${activeIcon?.startsWith(e.id + ':') ? '' : 'secondary'}`}
                onClick={(ev) => pick(e.icon_themes.map((t) => ({ label: t.label, run: () => void setIconTheme(e, t).catch((err) => toast(`아이콘 테마 적용 실패: ${err}`)) })), ev.clientX, ev.clientY)}
              >
                아이콘
              </button>
            )}
            <button className="btn small secondary" title="제거" onClick={() => void uninstallExt(e)}>
              <span className="codicon codicon-trash" />
            </button>
          </div>
        </div>
      ))}

      <div className="section-title">
        Open VSX {total > 0 && <span className="ext-ver">{total.toLocaleString()}개</span>}
        {loading && <span className="codicon codicon-loading codicon-modifier-spin" />}
      </div>
      {error && <div className="ext-hint ext-warn">검색 실패: {error}</div>}
      {!loading && !error && results.length === 0 && <div className="ext-hint">결과가 없습니다.</div>}
      {results.map((r) => {
        const id = `${r.namespace}.${r.name}`
        const have = byId.get(id)
        const update = have && have.version !== r.version
        return (
          <div key={id} className="ext-item" title={r.description ?? ''}>
            {r.icon ? <img className="ext-icon" src={r.icon} alt="" loading="lazy" /> : <span className="ext-icon codicon codicon-extensions" />}
            <div className="ext-main">
              <div className="ext-name">{r.displayName}</div>
              <div className="ext-desc">{r.description}</div>
              <div className="ext-sub">
                {r.namespace}
                {r.verified && <span className="codicon codicon-verified-filled ext-verified" title="확인된 게시자" />} · ↓{fmt(r.downloadCount)}
              </div>
            </div>
            <div className="ext-actions">
              {have && !update ? (
                <span className="ext-installed">설치됨</span>
              ) : (
                <button className="btn small" disabled={!!busy[id]} onClick={() => void installExt(r.namespace, r.name)}>
                  {busy[id] ? '설치 중…' : update ? '업데이트' : '설치'}
                </button>
              )}
            </div>
          </div>
        )
      })}
      <div className="ext-hint">VS Code 확장 중 색 테마·파일 아이콘 테마·스니펫만 씁니다. 확장 코드(명령·언어 기능 등)는 실행하지 않습니다.</div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
  )
}
