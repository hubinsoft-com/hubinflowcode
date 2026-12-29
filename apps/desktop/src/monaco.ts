// Monaco 초기화: 워커 연결, 테마, 확장자 → 언어 판별
import * as monaco from 'monaco-editor'
import EditorWorker from 'monaco-editor/editor/editor.worker.js?worker'
import JsonWorker from 'monaco-editor/language/json/json.worker.js?worker'
import CssWorker from 'monaco-editor/language/css/css.worker.js?worker'
import HtmlWorker from 'monaco-editor/language/html/html.worker.js?worker'
import TsWorker from 'monaco-editor/language/typescript/ts.worker.js?worker'
import { uriPath } from './platform'

;(self as any).MonacoEnvironment = {
  getWorker(_: string, label: string) {
    if (label === 'json') return new JsonWorker()
    if (label === 'css' || label === 'scss' || label === 'less') return new CssWorker()
    if (label === 'html' || label === 'handlebars' || label === 'razor') return new HtmlWorker()
    if (label === 'typescript' || label === 'javascript') return new TsWorker()
    return new EditorWorker()
  },
}

monaco.editor.defineTheme('hfc-dark', {
  base: 'vs-dark',
  inherit: true,
  rules: [],
  colors: {
    'editor.background': '#181818',
    'editor.lineHighlightBackground': '#1f1f1f',
    'editorGutter.background': '#181818',
    'editorLineNumber.foreground': '#6e7681',
    'editorLineNumber.activeForeground': '#cccccc',
    'editorWidget.background': '#202020',
    'editor.selectionBackground': '#264f78',
  },
})
monaco.editor.setTheme('hfc-dark')

// TS/JS 진단은 프로젝트 전체 맥락이 없으면 오탐이 많아 의미 검사를 끈다 (LSP 단계에서 대체)
const tsd = (monaco.languages as any).typescript
if (tsd) {
  tsd.typescriptDefaults.setDiagnosticsOptions({ noSemanticValidation: true, noSyntaxValidation: false })
  tsd.javascriptDefaults.setDiagnosticsOptions({ noSemanticValidation: true, noSyntaxValidation: false })
}

const byExt = new Map<string, string>()
const byName = new Map<string, string>()
for (const l of monaco.languages.getLanguages()) {
  for (const e of l.extensions ?? []) byExt.set(e.toLowerCase(), l.id)
  for (const f of l.filenames ?? []) byName.set(f.toLowerCase(), l.id)
}
const extra: Record<string, string> = { '.rs': 'rust', '.toml': 'ini', '.mjs': 'javascript', '.cjs': 'javascript', '.mdx': 'markdown', '.zsh': 'shell' }

export function languageOf(path: string): string {
  const name = path.split('/').pop()!.toLowerCase()
  if (byName.has(name)) return byName.get(name)!
  const dot = name.lastIndexOf('.')
  const ext = dot >= 0 ? name.slice(dot) : ''
  return extra[ext] ?? byExt.get(ext) ?? 'plaintext'
}

export { monaco }

/** 정의로 이동 등에서 다른 파일을 열 때 hfc 탭으로 연다 */
export function installEditorOpener(open: (path: string, line: number, col: number) => void) {
  monaco.editor.registerEditorOpener({
    openCodeEditor(_source, resource, selectionOrPosition) {
      if (resource.scheme !== 'file') return false
      let line = 1
      let col = 0
      if (selectionOrPosition) {
        if ('startLineNumber' in selectionOrPosition) {
          line = selectionOrPosition.startLineNumber
          col = selectionOrPosition.startColumn - 1
        } else {
          line = selectionOrPosition.lineNumber
          col = selectionOrPosition.column - 1
        }
      }
      open(uriPath(resource), line, col)
      return true
    },
  })
}
