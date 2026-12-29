// Changes 뷰 (GitHub Desktop식): 위쪽 브랜치·동기화, 탭 '변경 사항 | 기록 | 리뷰'. 리뷰 탭은 에이전트 리뷰(범위·코멘트·체크포인트)
import { useEffect, useState } from 'react'
import { onDaemonEvent } from '../ipc'
import { activeWorkspace, useStore } from '../store'
import { deleteComment, listCheckpoints, openReview, restoreCheckpoint, submitComments, useReview, type Checkpoint } from '../review'
import { useGit } from '../git'
import { ChangesTab, HistoryTab, SyncHeader } from './GitChanges'

const statusLabel: Record<string, string> = { A: 'A', M: 'M', D: 'D', R: 'R', U: 'U', C: 'C', T: 'M' }
const statusClass: Record<string, string> = { A: 'git-added', U: 'git-untracked', D: 'git-deleted', M: 'git-modified', R: 'git-modified' }

function ReviewTab() {
  const ws = useStore(activeWorkspace)
  const { scope, files, comments, loading, setScope, refresh } = useReview()
  const [cps, setCps] = useState<Checkpoint[]>([])
  const loadCps = () => void listCheckpoints().then(setCps)
  useEffect(loadCps, [ws?.id, files])

  useEffect(() => {
    void refresh()
  }, [ws?.id])

  useEffect(() => {
    let t: number | undefined
    const un = onDaemonEvent((m) => {
      if ((m.method === 'fs.changed' && m.params?.root === ws?.path) || m.method === 'comment.updated') {
        window.clearTimeout(t)
        t = window.setTimeout(() => void refresh(), 300)
      }
    })
    return () => void un.then((f) => f())
  }, [ws?.path])

  if (!ws) return null
  const drafts = comments.filter((c) => c.state === 'draft')
  const sent = comments.filter((c) => c.state === 'sent')

  return (
    <div className="changes-view">
      <div className="segmented review-scopes">
        <button className={scope === 'turn' ? 'on' : ''} onClick={() => setScope('turn')} title="마지막 체크포인트(턴 시작) 이후 에이전트가 바꾼 것">
          이번 턴
        </button>
        <button className={scope === 'uncommitted' ? 'on' : ''} onClick={() => setScope('uncommitted')}>
          미커밋
        </button>
        <button className={scope === 'branch' ? 'on' : ''} onClick={() => setScope('branch')} title="기준 브랜치와 갈라진 지점부터">
          브랜치 전체
        </button>
        <button title="새로 고침" onClick={() => void refresh()}>
          <span className={`codicon codicon-refresh ${loading ? 'codicon-modifier-spin' : ''}`} />
        </button>
      </div>
      <div className="section-title">변경 {files.length}</div>
      {files.length === 0 && <div className="empty-hint">{scope === 'turn' && cps.length === 0 ? '아직 체크포인트가 없습니다 (에이전트 턴이 시작되면 생깁니다).' : '변경 사항이 없습니다.'}</div>}
      {files.map((f) => {
        const n = comments.filter((c) => c.path === f.path && c.state === 'draft').length
        return (
          <div key={f.path} className="tree-row file" onClick={() => openReview(f.path)} title={f.path}>
            <span className="codicon codicon-file" />
            <span className={`tree-label ${statusClass[f.status] ?? ''}`}>{f.path.split('/').pop()}</span>
            <span className="tree-dim">{f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : ''}</span>
            {n > 0 && (
              <span className="tree-badge">
                <span className="codicon codicon-comment" /> {n}
              </span>
            )}
            <span className="diffstat">
              {f.added != null && <span className="git-added">+{f.added}</span>} {f.removed != null && f.removed > 0 && <span className="git-deleted">−{f.removed}</span>}
            </span>
            <span className={`git-badge ${statusClass[f.status] ?? ''}`}>{statusLabel[f.status] ?? f.status}</span>
          </div>
        )
      })}
      <div className="section-title">
        코멘트 {drafts.length}
        {drafts.length > 0 && (
          <button className="btn small" onClick={submitComments} title="초안 코멘트를 묶어 에이전트 입력창에 붙여 넣습니다">
            에이전트에게 보내기
          </button>
        )}
      </div>
      {drafts.map((c) => (
        <div key={c.id} className="comment-row" onClick={() => openReview(c.path)}>
          <div className="comment-loc">
            {c.path}:{c.line_start}
            {c.line_end !== c.line_start ? `-${c.line_end}` : ''}
            <button
              title="삭제"
              onClick={(e) => {
                e.stopPropagation()
                deleteComment(c.id)
              }}
            >
              <span className="codicon codicon-trash" />
            </button>
          </div>
          <div className="comment-body">{c.body}</div>
        </div>
      ))}
      <div className="section-title">체크포인트 {cps.length}</div>
      {cps.slice(0, 15).map((cp) => (
        <div key={cp.ref} className="tree-row file" title={cp.commit}>
          <span className="codicon codicon-history" />
          <span className="tree-label">{new Date(cp.created_ms).toLocaleTimeString()}</span>
          <span className="tree-dim">{cp.label.replace('hfc checkpoint: ', '')}</span>
          <span className="tree-actions">
            <button title="이 시점으로 파일 되돌리기" onClick={() => restoreCheckpoint(cp)}>
              <span className="codicon codicon-discard" />
            </button>
          </span>
        </div>
      ))}
      {sent.length > 0 && <div className="section-title dim">보낸 코멘트 {sent.length}</div>}
      {sent.slice(-20).map((c) => (
        <div key={c.id} className="comment-row sent">
          <div className="comment-loc">
            {c.path}:{c.line_start} → 세션 {c.sent_to}
          </div>
          <div className="comment-body">{c.body}</div>
        </div>
      ))}
    </div>
  )
}

type Tab = 'changes' | 'history' | 'review'

export function ChangesView() {
  const ws = useStore(activeWorkspace)
  const [tab, setTab] = useState<Tab>('changes')
  const count = useGit((s) => s.files.length)
  const drafts = useReview((s) => s.comments.filter((c) => c.state === 'draft').length)

  // 파일 변화 → 변경 목록. .git 변화(에이전트가 터미널에서 커밋·pull 등)는 감시에 안 잡히므로 5초마다 동기화 상태를 읽고 HEAD가 바뀌면 다시 읽는다
  useEffect(() => {
    if (!ws) return
    const g = useGit.getState()
    void g.refreshChanges()
    void g.refreshSync()
    void useReview.getState().refresh()
    let head: string | null | undefined
    const poll = window.setInterval(async () => {
      const s = await useGit.getState().refreshSync()
      if (s && head !== undefined && s.head !== head) {
        void useGit.getState().refreshChanges()
        void useGit.getState().refreshLog()
      }
      head = s?.head ?? null
    }, 5000)
    let t: number | undefined
    const un = onDaemonEvent((m) => {
      if (m.method === 'fs.changed' && m.params?.root === ws.path) {
        window.clearTimeout(t)
        t = window.setTimeout(() => void useGit.getState().refreshChanges(), 300)
      }
    })
    return () => {
      window.clearInterval(poll)
      window.clearTimeout(t)
      void un.then((f) => f())
    }
  }, [ws?.id, ws?.path])

  if (!ws) return <div className="empty-hint">열린 워크스페이스가 없습니다.</div>
  return (
    <div className="gh-view">
      <SyncHeader />
      <div className="gh-tabs">
        <button className={tab === 'changes' ? 'on' : ''} onClick={() => setTab('changes')}>
          변경 사항{count > 0 && <span className="gh-tab-count">{count}</span>}
        </button>
        <button className={tab === 'history' ? 'on' : ''} onClick={() => (setTab('history'), void useGit.getState().refreshLog())}>
          기록
        </button>
        <button className={tab === 'review' ? 'on' : ''} onClick={() => setTab('review')} title="에이전트 리뷰: 이번 턴·브랜치 전체, 코멘트, 체크포인트">
          리뷰{drafts > 0 && <span className="gh-tab-count">{drafts}</span>}
        </button>
      </div>
      <div className="gh-tab-body">{tab === 'changes' ? <ChangesTab /> : tab === 'history' ? <HistoryTab /> : <ReviewTab />}</div>
    </div>
  )
}
