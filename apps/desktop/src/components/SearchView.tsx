// Search 뷰: 워크스페이스 전체 검색 (ripgrep 엔진, 대소문자·단어·정규식, 포함·제외 glob)
import { useEffect, useRef, useState } from 'react'
import { rpc } from '../ipc'
import { activeWorkspace, useStore } from '../store'
import { openFile } from '../editors'

interface Match {
  line: number
  text: string
  ranges: [number, number][]
}
interface FileHit {
  path: string
  matches: Match[]
}

export function SearchView() {
  const ws = useStore(activeWorkspace)
  const [q, setQ] = useState('')
  const [include, setInclude] = useState('')
  const [exclude, setExclude] = useState('')
  const [opts, setOpts] = useState({ case_sensitive: false, whole_word: false, regex: false })
  const [res, setRes] = useState<{ files: FileHit[]; total: number; truncated: boolean } | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})
  const inputRef = useRef<HTMLInputElement>(null)
  const seq = useRef(0)

  const seed = useStore((s) => s.searchInclude)
  useEffect(() => {
    inputRef.current?.focus()
  }, [])
  // 폴더에서 찾기: 포함 glob을 채우고 검색어 입력으로 간다
  useEffect(() => {
    if (seed == null) return
    setInclude(seed)
    useStore.setState({ searchInclude: null })
    inputRef.current?.focus()
  }, [seed])

  useEffect(() => {
    if (!ws) return
    const my = ++seq.current
    const t = window.setTimeout(async () => {
      if (!q) return setRes(null)
      try {
        const split = (s: string) => s.split(',').map((x) => x.trim()).filter(Boolean)
        const r = await rpc<{ files: FileHit[]; total: number; truncated: boolean }>('search', {
          root: ws.path,
          pattern: q,
          include: split(include),
          exclude: split(exclude),
          ...opts,
        })
        if (my === seq.current) {
          setRes(r)
          setErr(null)
        }
      } catch (e) {
        if (my === seq.current) setErr(String(e))
      }
    }, 250)
    return () => window.clearTimeout(t)
  }, [q, include, exclude, opts, ws?.path])

  if (!ws) return <div className="empty-hint">열린 워크스페이스가 없습니다.</div>
  const toggle = (k: keyof typeof opts, label: string, title: string) => (
    <button className={`search-opt ${opts[k] ? 'on' : ''}`} title={title} onClick={() => setOpts((o) => ({ ...o, [k]: !o[k] }))}>
      {label}
    </button>
  )

  return (
    <div className="search-view">
      <div className="search-box">
        <input ref={inputRef} value={q} placeholder="검색" onChange={(e) => setQ(e.target.value)} />
        {toggle('case_sensitive', 'Aa', '대소문자 구분')}
        {toggle('whole_word', 'ab', '단어 단위')}
        {toggle('regex', '.*', '정규식')}
      </div>
      <input className="search-glob" value={include} placeholder="포함할 파일 (예: *.ts, src/**)" onChange={(e) => setInclude(e.target.value)} />
      <input className="search-glob" value={exclude} placeholder="제외할 파일" onChange={(e) => setExclude(e.target.value)} />
      {err && <div className="search-summary error">{err}</div>}
      {res && (
        <div className="search-summary">
          {res.files.length}개 파일에서 {res.total}개 결과{res.truncated ? ' (일부만 표시)' : ''}
        </div>
      )}
      <div className="search-results">
        {res?.files.map((f) => (
          <div key={f.path}>
            <div className="tree-row file" onClick={() => setCollapsed((c) => ({ ...c, [f.path]: !c[f.path] }))}>
              <span className={`codicon codicon-${collapsed[f.path] ? 'chevron-right' : 'chevron-down'}`} />
              <span className="codicon codicon-file" />
              <span className="tree-label">{f.path.split('/').pop()}</span>
              <span className="tree-dim">{f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : ''}</span>
              <span className="tree-badge">{f.matches.length}</span>
            </div>
            {!collapsed[f.path] &&
              f.matches.map((m, i) => (
                <div
                  key={i}
                  className="tree-row search-line"
                  onClick={() => void openFile(`${ws.path}/${f.path}`, { line: m.line, col: m.ranges[0]?.[0] ?? 0, len: (m.ranges[0]?.[1] ?? 0) - (m.ranges[0]?.[0] ?? 0) })}
                >
                  <Highlight text={m.text} ranges={m.ranges} />
                </div>
              ))}
          </div>
        ))}
      </div>
    </div>
  )
}

/** UTF-16 범위로 일치 부분 강조 (앞부분이 길면 잘라 보여 준다) */
function Highlight({ text, ranges }: { text: string; ranges: [number, number][] }) {
  const first = ranges[0]?.[0] ?? 0
  const cut = first > 30 ? first - 20 : 0
  const parts: React.ReactNode[] = []
  let pos = cut
  for (const [s, e] of ranges) {
    if (e <= pos) continue
    parts.push(text.slice(pos, Math.max(s, pos)))
    parts.push(<mark key={s}>{text.slice(Math.max(s, pos), e)}</mark>)
    pos = e
  }
  parts.push(text.slice(pos))
  return (
    <span className="search-text">
      {cut > 0 ? '…' : ''}
      {parts}
    </span>
  )
}
