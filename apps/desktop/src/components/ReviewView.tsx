// 리뷰 탭: Monaco diff (원본 ↔ 작업 트리), 거터 +로 코멘트, 코멘트를 줄 아래에 표시, 수정본은 바로 편집·저장
import { useEffect, useRef, useState } from 'react'
import { fontSize } from '../zoom'
import { monaco, languageOf } from '../monaco'
import { rpc } from '../ipc'
import { loadFile, useFileState } from '../editors'
import { addComment, deleteComment, useReview, type Comment } from '../review'

interface Props {
  root: string
  reviewPath: string
  base: string
  workspaceId: number
}

export function ReviewView({ root, reviewPath, base, workspaceId }: Props) {
  const host = useRef<HTMLDivElement>(null)
  const diffRef = useRef<monaco.editor.IStandaloneDiffEditor | null>(null)
  const comments = useReview((s) => s.comments)
  /** diff 모델이 붙었는지 (deleted: 작업 트리에서 지워진 파일) */
  const [loaded, setLoaded] = useState<{ deleted: boolean } | null>(null)
  const readOnly = useFileState((s) => s.readOnly[`${root}/${reviewPath}`])

  useEffect(() => {
    let disposed = false
    setLoaded(null)
    const diff = monaco.editor.createDiffEditor(host.current!, {
      automaticLayout: true,
      renderSideBySide: true,
      fontSize: fontSize(),
      glyphMargin: true,
      originalEditable: false,
      renderMarginRevertIcon: false,
    })
    diffRef.current = diff
    const abs = `${root}/${reviewPath}`
    const lang = languageOf(reviewPath)
    let tempModified: monaco.editor.ITextModel | null = null
    let original: monaco.editor.ITextModel | null = null
    void (async () => {
      const pair = await rpc<{ original: string | null; modified: string | null }>('review.file', { workspace_id: workspaceId, base, path: reviewPath })
      if (disposed) return
      original = monaco.editor.createModel(pair.original ?? '', lang, monaco.Uri.parse(`hfc-git:/${base}/${reviewPath}?${Date.now()}`))
      let modified: monaco.editor.ITextModel
      if (pair.modified != null) {
        modified = (await loadFile(abs)).model // 편집기 탭과 같은 모델 → 여기서 고쳐도 ⌘S로 저장
      } else {
        tempModified = monaco.editor.createModel('', lang)
        modified = tempModified
      }
      if (disposed) return
      diff.setModel({ original, modified })
      setLoaded({ deleted: pair.modified == null })
    })()

    // 거터 + : 마우스가 올라간 줄에 표시, 누르면 코멘트
    const ed = diff.getModifiedEditor()
    ed.updateOptions({ glyphMargin: true })
    let hoverDeco = ed.createDecorationsCollection()
    const d1 = ed.onMouseMove((e) => {
      const line = e.target.position?.lineNumber
      if (!line) return hoverDeco.clear()
      hoverDeco.set([{ range: new monaco.Range(line, 1, line, 1), options: { glyphMarginClassName: 'codicon codicon-add review-add-glyph', glyphMarginHoverMessage: { value: '리뷰 코멘트 추가' } } }])
    })
    const d2 = ed.onMouseDown((e) => {
      if (e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return
      const line = e.target.position?.lineNumber
      if (!line) return
      const sel = ed.getSelection()
      const [s, end] = sel && !sel.isEmpty() && sel.startLineNumber <= line && line <= sel.endLineNumber ? [sel.startLineNumber, sel.endLineNumber] : [line, line]
      const quote = ed.getModel()!.getValueInRange(new monaco.Range(s, 1, end, ed.getModel()!.getLineMaxColumn(end)))
      addComment(reviewPath, s, end, quote)
    })
    const action = ed.addAction({
      id: 'hfc.review.addComment',
      label: '리뷰 코멘트 추가',
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyMod.Alt | monaco.KeyCode.KeyC],
      contextMenuGroupId: 'navigation',
      run: (editor) => {
        const sel = editor.getSelection()!
        const m = editor.getModel()!
        const quote = m.getValueInRange(new monaco.Range(sel.startLineNumber, 1, sel.endLineNumber, m.getLineMaxColumn(sel.endLineNumber)))
        addComment(reviewPath, sel.startLineNumber, sel.endLineNumber, quote)
      },
    })
    return () => {
      disposed = true
      d1.dispose()
      d2.dispose()
      action.dispose()
      hoverDeco.clear()
      diff.setModel(null)
      diff.dispose()
      original?.dispose()
      tempModified?.dispose()
      diffRef.current = null
    }
  }, [root, reviewPath, base, workspaceId])

  // 지워진 파일과 바이너리·20MB 초과·UTF-8 아닌 파일은 수정본도 편집하지 못하게 한다 (저장하면 원본이 망가진다)
  useEffect(() => {
    if (loaded) diffRef.current?.getModifiedEditor().updateOptions({ readOnly: loaded.deleted || !!readOnly })
  }, [loaded, readOnly])

  // 코멘트를 줄 아래 view zone으로 그린다 (모델이 붙은 뒤에야 그릴 수 있다)
  useEffect(() => {
    const diff = diffRef.current
    if (!diff || !loaded) return
    const ed = diff.getModifiedEditor()
    const mine = comments.filter((c) => c.path === reviewPath)
    const ids: string[] = []
    const glyphs = ed.createDecorationsCollection(
      mine.map((c) => ({ range: new monaco.Range(c.line_start, 1, c.line_end, 1), options: { isWholeLine: true, className: c.state === 'draft' ? 'review-commented-line' : '', glyphMarginClassName: 'codicon codicon-comment review-comment-glyph' } })),
    )
    ed.changeViewZones((acc) => {
      for (const c of mine) ids.push(acc.addZone({ afterLineNumber: c.line_end, heightInPx: 30 + 18 * Math.min(4, c.body.split('\n').length), domNode: commentNode(c) }))
    })
    return () => {
      glyphs.clear()
      ed.changeViewZones((acc) => ids.forEach((id) => acc.removeZone(id)))
    }
  }, [comments, reviewPath, loaded])

  return <div ref={host} className="editor-host" />
}

function commentNode(c: Comment) {
  const el = document.createElement('div')
  el.className = `review-zone ${c.state}`
  const head = document.createElement('div')
  head.className = 'review-zone-head'
  head.textContent = c.state === 'draft' ? '💬 초안' : `✓ 세션 ${c.sent_to}에 보냄`
  if (c.state === 'draft') {
    const del = document.createElement('button')
    del.className = 'codicon codicon-trash'
    del.title = '삭제'
    del.onclick = () => deleteComment(c.id)
    head.appendChild(del)
  }
  const body = document.createElement('div')
  body.className = 'review-zone-body'
  body.textContent = c.body
  el.append(head, body)
  return el
}
