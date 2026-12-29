// Monaco 편집기 탭: 모델 연결, 위치 복원·이동, 충돌 배너
import { useEffect, useRef } from 'react'
import { fontSize } from '../zoom'
import { monaco } from '../monaco'
import { getOpenFile, keepFocusOnOpen, loadFile, openDiskDiff, pendingReveal, resolveConflict, saveViewState, useFileState } from '../editors'

export function EditorView({ path, active }: { path: string; active: boolean }) {
  const host = useRef<HTMLDivElement>(null)
  const ed = useRef<monaco.editor.IStandaloneCodeEditor | null>(null)
  const conflict = useFileState((s) => s.conflict[path])
  const readOnly = useFileState((s) => s.readOnly[path])

  useEffect(() => {
    let disposed = false
    const editor = monaco.editor.create(host.current!, {
      automaticLayout: true,
      fontFamily: "Menlo, 'SF Mono', 'D2Coding', 'Cascadia Mono', Consolas, monospace",
      fontSize: fontSize(),
      minimap: { enabled: true },
      scrollBeyondLastLine: false,
      smoothScrolling: true,
      renderWhitespace: 'selection',
      bracketPairColorization: { enabled: true },
      model: null,
    })
    ed.current = editor
    const reveal = () => {
      const r = pendingReveal.get(path)
      if (!r) return
      pendingReveal.delete(path)
      const col = (r.col ?? 0) + 1
      editor.setSelection(new monaco.Selection(r.line, col, r.line, col + (r.len ?? 0)))
      editor.revealLineInCenter(r.line)
      editor.focus()
    }
    void loadFile(path).then((f) => {
      if (disposed) return
      editor.setModel(f.model)
      editor.updateOptions({ readOnly: !!f.readOnly })
      if (f.viewState) editor.restoreViewState(f.viewState)
      reveal()
    })
    const onReveal = (e: Event) => (e as CustomEvent).detail === path && reveal()
    const onFocus = (e: Event) => (e as CustomEvent).detail === path && editor.focus()
    const onSaveVs = (e: Event) => (e as CustomEvent).detail === path && saveViewState(path, editor.saveViewState())
    window.addEventListener('hfc-reveal', onReveal)
    window.addEventListener('hfc-focus-editor', onFocus)
    window.addEventListener('hfc-save-viewstate', onSaveVs)
    return () => {
      window.removeEventListener('hfc-save-viewstate', onSaveVs)
      disposed = true
      window.removeEventListener('hfc-reveal', onReveal)
      window.removeEventListener('hfc-focus-editor', onFocus)
      if (getOpenFile(path)) saveViewState(path, editor.saveViewState())
      editor.setModel(null)
      editor.dispose()
      ed.current = null
    }
  }, [path])

  // 바이너리·20MB 초과·UTF-8 아닌 파일은 편집하지 못하게 한다 (저장하면 원본이 망가진다)
  useEffect(() => {
    ed.current?.updateOptions({ readOnly: !!readOnly })
  }, [readOnly])

  useEffect(() => {
    if (!active) return
    // 탐색기에서 한 번 클릭해 연 파일은 포커스를 탐색기에 남긴다
    if (keepFocusOnOpen.delete(path)) return
    setTimeout(() => ed.current?.focus(), 0)
  }, [active])

  return (
    <div className="editor-wrap">
      {conflict && (
        <div className="editor-banner">
          <span className="codicon codicon-warning" /> 디스크의 파일이 바뀌었습니다 (편집 중이라 자동 반영하지 않음).
          <button onClick={() => void openDiskDiff(path)}>비교</button>
          <button onClick={() => resolveConflict(path)}>해결…</button>
        </div>
      )}
      {readOnly && (
        <div className="editor-banner">
          <span className="codicon codicon-lock" /> {readOnly}
        </div>
      )}
      <div ref={host} className="editor-host" />
    </div>
  )
}

export function DiffView({ original, modified, readOnly }: { original: string; modified: string; readOnly?: boolean }) {
  const host = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const o = monaco.editor.getModel(monaco.Uri.parse(original))
    const m = monaco.editor.getModel(monaco.Uri.parse(modified))
    const d = monaco.editor.createDiffEditor(host.current!, { automaticLayout: true, renderSideBySide: true, fontSize: fontSize(), readOnly: !!readOnly })
    if (o && m) d.setModel({ original: o, modified: m })
    // 모델이 버려지기 직전에 먼저 놓는다 (diff 편집기가 버려진 모델을 붙들면 Monaco 오류)
    const release = (e: Event) => {
      const uri = (e as CustomEvent<string>).detail
      if (uri === original || uri === modified) d.setModel(null)
    }
    window.addEventListener('hfc-release-model', release)
    return () => {
      window.removeEventListener('hfc-release-model', release)
      d.setModel(null)
      d.dispose()
    }
  }, [original, modified, readOnly])
  return <div ref={host} className="editor-host" />
}
