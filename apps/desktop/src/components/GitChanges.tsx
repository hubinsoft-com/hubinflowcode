// GitHub Desktop식 Changes 뷰 조각: 위쪽 브랜치·동기화 버튼, '변경 사항' 탭(체크박스·커밋 상자), '기록' 탭(커밋 → 파일 → diff)
import { useEffect, useRef, useState } from 'react'
import { activeWorkspace, useStore } from '../store'
import { copyText, isRemote, revealPath } from '../ipc'
import { openFile } from '../editors'
import { openReview, pushAndPr, type ChangedFile } from '../review'
import { ago, commitFiles, commitSelected, confirmDiscard, openCommitDiff, runSync, syncAction, useGit, type CommitInfo } from '../git'
import { ContextMenu, type MenuItem } from './ContextMenu'
import { FileIcon } from './FileIcon'
import { keyLabel, modKey } from '../platform'

const statusClass: Record<string, string> = { A: 'git-added', U: 'git-added', D: 'git-deleted', M: 'git-modified', R: 'git-renamed', C: 'git-renamed', T: 'git-modified' }
const statusIcon: Record<string, string> = { A: 'diff-added', U: 'diff-added', D: 'diff-removed', M: 'diff-modified', R: 'diff-renamed', C: 'diff-renamed', T: 'diff-modified' }

type Menu = { x: number; y: number; items: MenuItem[] } | null

function FileStatus({ status }: { status: string }) {
  return <span className={`codicon codicon-${statusIcon[status] ?? 'diff-modified'} gh-status ${statusClass[status] ?? ''}`} title={status} />
}

function PathLabel({ path }: { path: string }) {
  const i = path.lastIndexOf('/')
  return (
    <span className="gh-path">
      <FileIcon name={path.slice(i + 1)} />
      {i >= 0 && <span className="gh-dir">{path.slice(0, i + 1)}</span>}
      <span className="gh-name">{path.slice(i + 1)}</span>
    </span>
  )
}

/** 위쪽: 현재 브랜치 + 상황에 맞는 Fetch/Pull/Push/게시 버튼 */
export function SyncHeader() {
  const sync = useGit((s) => s.sync)
  const busy = useGit((s) => s.busy)
  const ws = useStore(activeWorkspace)
  const action = syncAction(sync)
  const [, tick] = useState(0)
  // "n분 전"을 새로 그리기 위해 30초마다
  useEffect(() => {
    const t = window.setInterval(() => tick((n) => n + 1), 30000)
    return () => window.clearInterval(t)
  }, [])
  const remote = sync?.upstream?.split('/')[0] ?? 'origin'
  const title =
    action === 'publish'
      ? '브랜치 게시'
      : action === 'pull'
        ? `Pull ${remote}`
        : action === 'push'
          ? `Push ${remote}`
          : action === 'fetch'
            ? `Fetch ${remote}`
            : '원격 없음'
  const sub =
    action === 'publish'
      ? `${remote}에 이 브랜치를 올립니다`
      : action === 'none'
        ? '이 저장소에 원격이 없습니다'
        : sync?.last_fetch_ms
          ? `마지막 fetch ${ago(sync.last_fetch_ms)}`
          : 'fetch 한 적 없음'
  const icon = action === 'pull' ? 'arrow-down' : action === 'push' || action === 'publish' ? 'arrow-up' : 'sync'
  return (
    <div className="gh-header">
      <div className="gh-branch" title={sync?.upstream ? `추적: ${sync.upstream}` : undefined}>
        <span className="codicon codicon-git-branch" />
        <span className="gh-cap">현재 브랜치</span>
        <span className="gh-branch-name">{sync?.branch ?? ws?.branch ?? '(detached)'}</span>
      </div>
      <div className="gh-sync-row">
        <button className="gh-sync" disabled={action === 'none' || !!busy} onClick={() => void runSync()}>
          <span className={`codicon codicon-${busy && busy !== 'commit' ? 'loading codicon-modifier-spin' : icon}`} />
          <span className="gh-sync-text">
            <span className="gh-sync-title">
              {title}
              {action === 'pull' && <span className="gh-count">↓{sync!.behind}</span>}
              {(action === 'push' || action === 'pull') && sync!.ahead > 0 && <span className="gh-count">↑{sync!.ahead}</span>}
            </span>
            <span className="gh-sync-sub">{sub}</span>
          </span>
        </button>
        {action !== 'none' && (
          <button className="gh-icon-btn" title="푸시하고 Pull Request 만들기 (gh 필요)" onClick={() => void pushAndPr()}>
            <span className="codicon codicon-git-pull-request" />
          </button>
        )}
      </div>
    </div>
  )
}

/** '변경 사항' 탭: 체크박스 파일 목록 + 아래 커밋 상자 */
export function ChangesTab() {
  const ws = useStore(activeWorkspace)
  const { files, excluded, toggle, setAll, busy, sync } = useGit()
  const [selected, setSelected] = useState<string | null>(null)
  const [summary, setSummary] = useState('')
  const [desc, setDesc] = useState('')
  const [menu, setMenu] = useState<Menu>(null)
  const [remote, setRemote] = useState(false)
  const allRef = useRef<HTMLInputElement>(null)
  useEffect(() => void isRemote().then(setRemote), [])
  const picked = files.filter((f) => !excluded.has(f.path)).length
  useEffect(() => {
    if (allRef.current) allRef.current.indeterminate = picked > 0 && picked < files.length
  }, [picked, files.length])
  if (!ws) return null
  const branch = sync?.branch ?? ws.branch ?? 'HEAD'
  const canCommit = !!summary.trim() && picked > 0 && !busy
  const commit = async () => {
    if (!canCommit) return
    if (await commitSelected(summary, desc)) {
      setSummary('')
      setDesc('')
    }
  }
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' && modKey(e) && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void commit()
    }
  }
  const open = (f: ChangedFile) => {
    setSelected(f.path)
    openReview(f.path, { scope: 'uncommitted', base: 'HEAD' })
  }
  const fileMenu = (f: ChangedFile): MenuItem[] => [
    { label: '변경 버리기...', run: () => confirmDiscard([f]) },
    'sep',
    ...(f.status !== 'D' ? [{ label: '편집기에서 열기', run: () => void openFile(`${ws.path}/${f.path}`) }] : []),
    ...(remote || f.status === 'D' ? [] : [{ label: 'Finder에 표시', run: () => void revealPath(`${ws.path}/${f.path}`).catch((e) => useStore.getState().showToast(String(e))) }]),
    { label: '경로 복사', run: () => void copyText(`${ws.path}/${f.path}`) },
    { label: '상대 경로 복사', run: () => void copyText(f.path) },
  ]

  return (
    <div className="gh-changes">
      <div
        className="gh-list-head"
        onContextMenu={(e) => {
          e.preventDefault()
          if (files.length) setMenu({ x: e.clientX, y: e.clientY, items: [{ label: '모든 변경 버리기...', run: () => confirmDiscard(files) }] })
        }}
      >
        <input ref={allRef} type="checkbox" className="gh-check" checked={files.length > 0 && picked === files.length} disabled={files.length === 0} onChange={(e) => setAll(e.target.checked)} />
        <span>변경된 파일 {files.length}개</span>
      </div>
      <div className="gh-list">
        {files.length === 0 && (
          <div className="gh-empty">
            <div className="gh-empty-title">로컬 변경 사항 없음</div>
            <div>이 저장소에 커밋하지 않은 변경이 없습니다.</div>
          </div>
        )}
        {files.map((f) => (
          <div
            key={f.path}
            className={`gh-file ${selected === f.path ? 'selected' : ''}`}
            title={f.orig_path ? `${f.orig_path} → ${f.path}` : f.path}
            onClick={() => open(f)}
            onContextMenu={(e) => {
              e.preventDefault()
              setSelected(f.path)
              setMenu({ x: e.clientX, y: e.clientY, items: fileMenu(f) })
            }}
          >
            <input type="checkbox" className="gh-check" checked={!excluded.has(f.path)} onClick={(e) => e.stopPropagation()} onChange={() => toggle(f.path)} />
            <PathLabel path={f.path} />
            <FileStatus status={f.status} />
          </div>
        ))}
      </div>
      <div className="gh-commit">
        <input className="gh-summary" value={summary} placeholder="요약 (필수)" onChange={(e) => setSummary(e.target.value)} onKeyDown={onKey} />
        <textarea className="gh-desc" value={desc} placeholder="설명" onChange={(e) => setDesc(e.target.value)} onKeyDown={onKey} />
        <button className="gh-commit-btn" disabled={!canCommit} onClick={() => void commit()} title={keyLabel('⌘⏎')}>
          {busy === 'commit' ? '커밋하는 중…' : picked > 0 && picked < files.length ? `파일 ${picked}개를 ${branch}에 커밋` : `${branch}에 커밋`}
        </button>
      </div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
  )
}

/** '기록' 탭: 커밋 목록, 펼치면 설명·바뀐 파일, 파일을 누르면 읽기 전용 diff */
export function HistoryTab() {
  const { log, logMore, refreshLog } = useGit()
  const [open, setOpen] = useState<string | null>(null)
  const [files, setFiles] = useState<Record<string, ChangedFile[]>>({})
  const [menu, setMenu] = useState<Menu>(null)
  useEffect(() => {
    if (log.length === 0) void refreshLog()
  }, [])
  const expand = (c: CommitInfo) => {
    setOpen(open === c.hash ? null : c.hash)
    if (!files[c.hash]) void commitFiles(c.hash).then((fs) => setFiles((m) => ({ ...m, [c.hash]: fs })))
  }
  if (log.length === 0) return <div className="gh-empty">커밋이 없습니다.</div>
  return (
    <div className="gh-history">
      {log.map((c) => (
        <div key={c.hash} className={`gh-commit-item ${open === c.hash ? 'open' : ''}`}>
          <div
            className="gh-commit-row"
            onClick={() => expand(c)}
            title={c.subject}
            onContextMenu={(e) => {
              e.preventDefault()
              setMenu({
                x: e.clientX,
                y: e.clientY,
                items: [
                  { label: 'SHA 복사', run: () => void copyText(c.hash) },
                  { label: '메시지 복사', run: () => void copyText(c.body ? `${c.subject}\n\n${c.body}` : c.subject) },
                ],
              })
            }}
          >
            <div className="gh-commit-subject">{c.subject}</div>
            <div className="gh-commit-meta">
              {c.author} · {ago(c.time * 1000)}
              {c.unpushed && <span className="codicon codicon-arrow-up gh-unpushed" title="아직 푸시하지 않은 커밋" />}
            </div>
          </div>
          {open === c.hash && (
            <div className="gh-commit-detail">
              {c.body && <div className="gh-commit-body">{c.body}</div>}
              <div className="gh-commit-sha">{c.short}</div>
              {!files[c.hash] && <div className="gh-dim">불러오는 중…</div>}
              {files[c.hash]?.map((f) => (
                <div key={f.path} className="gh-file" title={f.orig_path ? `${f.orig_path} → ${f.path}` : f.path} onClick={() => void openCommitDiff(c, f)}>
                  <PathLabel path={f.path} />
                  <span className="diffstat">
                    {f.added != null && <span className="git-added">+{f.added}</span>} {f.removed ? <span className="git-deleted">−{f.removed}</span> : null}
                  </span>
                  <FileStatus status={f.status} />
                </div>
              ))}
            </div>
          )}
        </div>
      ))}
      {logMore && (
        <button className="gh-more" onClick={() => void refreshLog(true)}>
          더 보기
        </button>
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
  )
}
