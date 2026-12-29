// 최소 LSP 클라이언트: 데몬이 중계하는 언어 서버와 JSON-RPC로 통신하고 Monaco 기능(호버·완성·정의·참조·이름 바꾸기·서식·진단)에 잇는다
import { Channel, invoke } from '@tauri-apps/api/core'
import { create } from 'zustand'
import { monaco } from './monaco'
import { HOST, onDaemonEvent, rpc } from './ipc'
import { uriPath } from './platform'

type Json = any

export interface Problem {
  path: string
  line: number
  col: number
  severity: number
  message: string
  source?: string
}

export const useLsp = create<{ servers: Record<string, string>; problems: Record<string, Problem[]> }>(() => ({ servers: {}, problems: {} }))

const lspLanguage: Record<string, string> = {
  rust: 'rust',
  typescript: 'typescript',
  javascript: 'javascript',
  python: 'python',
  go: 'go',
  c: 'c',
  cpp: 'cpp',
}

const enc = new TextEncoder()
const dec = new TextDecoder()

class LspClient {
  streamId = 0
  server = ''
  caps: Json = {}
  ready: Promise<void>
  private pending = new Map<number, { resolve: (v: Json) => void; reject: (e: Error) => void }>()
  private nextId = 1
  private buf = new Uint8Array(0)
  private versions = new Map<string, number>()
  private flushers = new Map<string, () => void>()

  constructor(
    public root: string,
    public language: string,
  ) {
    this.ready = this.start()
    this.ready.catch(() => {}) // 실패는 상태 표시줄에 나타난다
  }

  private async start() {
    const key = `${this.root}|${this.language}`
    useLsp.setState((s) => ({ servers: { ...s.servers, [key]: 'starting' } }))
    const ch = new Channel<ArrayBuffer>()
    ch.onmessage = (m) => this.onBytes(new Uint8Array(m as ArrayBuffer))
    // 서버 프로세스가 끝나면 대기 중인 요청을 모두 실패시킨다
    void onDaemonEvent((m) => {
      if (m.method !== 'lsp.exited' || m.params?.stream_id !== this.streamId) return
      for (const p of this.pending.values()) p.reject(new Error('language server exited'))
      this.pending.clear()
      useLsp.setState((s) => ({ servers: { ...s.servers, [key]: `✗ ${this.server || this.language} exited` } }))
    })
    try {
      const r = await invoke<{ stream_id: number; server: string }>('lsp_start', { host: HOST, root: this.root, language: this.language, onData: ch })
      this.streamId = r.stream_id
      this.server = r.server
      const init = await this.request('initialize', {
        processId: null,
        rootUri: monaco.Uri.file(this.root).toString(),
        workspaceFolders: [{ uri: monaco.Uri.file(this.root).toString(), name: this.root.split('/').pop() }],
        capabilities: {
          textDocument: {
            synchronization: { didSave: true, dynamicRegistration: false },
            hover: { contentFormat: ['markdown', 'plaintext'] },
            completion: { completionItem: { snippetSupport: true, documentationFormat: ['markdown', 'plaintext'] } },
            definition: { linkSupport: true },
            references: {},
            rename: { prepareSupport: false },
            documentSymbol: { hierarchicalDocumentSymbolSupport: true },
            formatting: {},
            signatureHelp: { signatureInformation: { documentationFormat: ['markdown', 'plaintext'] } },
            publishDiagnostics: { relatedInformation: false },
          },
          workspace: { configuration: true, workspaceFolders: true },
          window: { workDoneProgress: false },
        },
      })
      this.caps = init.capabilities ?? {}
      this.notify('initialized', {})
      useLsp.setState((s) => ({ servers: { ...s.servers, [key]: `${this.server} ✓` } }))
    } catch (e) {
      useLsp.setState((s) => ({ servers: { ...s.servers, [key]: `✗ ${String(e).replace(/^.*?: /, '')}` } }))
      throw e
    }
  }

  private onBytes(chunk: Uint8Array) {
    const b = new Uint8Array(this.buf.length + chunk.length)
    b.set(this.buf)
    b.set(chunk, this.buf.length)
    this.buf = b
    for (;;) {
      let headerEnd = -1
      for (let i = 0; i + 3 < this.buf.length; i++) {
        if (this.buf[i] === 13 && this.buf[i + 1] === 10 && this.buf[i + 2] === 13 && this.buf[i + 3] === 10) {
          headerEnd = i
          break
        }
      }
      if (headerEnd < 0) return
      const header = dec.decode(this.buf.slice(0, headerEnd))
      const len = Number(/Content-Length:\s*(\d+)/i.exec(header)?.[1] ?? 0)
      if (this.buf.length < headerEnd + 4 + len) return
      const body = dec.decode(this.buf.slice(headerEnd + 4, headerEnd + 4 + len))
      this.buf = this.buf.slice(headerEnd + 4 + len)
      try {
        this.handle(JSON.parse(body))
      } catch {
        /* 잘못된 메시지 무시 */
      }
    }
  }

  private handle(m: Json) {
    if (m.id != null && (m.result !== undefined || m.error) && this.pending.has(m.id)) {
      const p = this.pending.get(m.id)!
      this.pending.delete(m.id)
      if (m.error) p.reject(new Error(m.error.message))
      else p.resolve(m.result)
      return
    }
    if (m.method === 'textDocument/publishDiagnostics') return applyDiagnostics(m.params)
    if (m.id != null && m.method) {
      // 서버 → 클라이언트 요청: 최소 응답
      let result: Json = null
      if (m.method === 'workspace/configuration') result = (m.params?.items ?? []).map(() => null)
      if (m.method === 'workspace/workspaceFolders') result = [{ uri: monaco.Uri.file(this.root).toString(), name: this.root.split('/').pop() }]
      this.send({ jsonrpc: '2.0', id: m.id, result })
    }
  }

  private send(m: Json) {
    const body = JSON.stringify(m)
    const len = enc.encode(body).length
    void invoke('lsp_send', { host: HOST, streamId: this.streamId, data: `Content-Length: ${len}\r\n\r\n${body}` })
  }

  request(method: string, params: Json): Promise<Json> {
    const id = this.nextId++
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.send({ jsonrpc: '2.0', id, method, params })
      setTimeout(() => {
        if (this.pending.delete(id)) reject(new Error(`${method} timeout`))
      }, 30000)
    })
  }

  notify(method: string, params: Json) {
    this.send({ jsonrpc: '2.0', method, params })
  }

  /** 모델을 서버에 연다 (변경은 전체 텍스트로 동기화) */
  open(model: monaco.editor.ITextModel) {
    const uri = model.uri.toString()
    if (this.versions.has(uri)) return
    this.versions.set(uri, 1)
    this.notify('textDocument/didOpen', { textDocument: { uri, languageId: this.language, version: 1, text: model.getValue() } })
    let timer: number | undefined
    const flush = () => {
      window.clearTimeout(timer)
      timer = undefined
      const v = (this.versions.get(uri) ?? 1) + 1
      this.versions.set(uri, v)
      this.notify('textDocument/didChange', { textDocument: { uri, version: v }, contentChanges: [{ text: model.getValue() }] })
    }
    const d = model.onDidChangeContent(() => {
      window.clearTimeout(timer)
      timer = window.setTimeout(flush, 150)
      this.flushers.set(uri, flush)
    })
    model.onWillDispose(() => {
      d.dispose()
      this.versions.delete(uri)
      this.notify('textDocument/didClose', { textDocument: { uri } })
    })
  }

  /** 요청 전에 밀린 변경을 보낸다 */
  flush(model: monaco.editor.ITextModel) {
    const f = this.flushers.get(model.uri.toString())
    if (f) {
      this.flushers.delete(model.uri.toString())
      f()
    }
  }

  saved(model: monaco.editor.ITextModel) {
    this.notify('textDocument/didSave', { textDocument: { uri: model.uri.toString() } })
  }
}

const clients = new Map<string, LspClient>()
const failed = new Set<string>()

function clientFor(model: monaco.editor.ITextModel): LspClient | null {
  for (const c of clients.values()) if (model.uri.scheme === 'file' && uriPath(model.uri).startsWith(c.root + '/') && lspLanguage[model.getLanguageId()] === c.language) return c
  return null
}

const MANIFESTS = ['Cargo.toml', 'package.json', 'tsconfig.json', 'jsconfig.json', 'go.mod', 'go.work', 'pyproject.toml', 'compile_commands.json']
const restartTimers = new Map<string, number>()

/** 언어 서버를 다시 띄우고 열린 모델을 다시 붙인다 (새 프로젝트 파일이 생겼을 때) */
function restartClient(key: string) {
  const c = clients.get(key)
  if (!c) return
  clients.delete(key)
  failed.delete(key)
  if (c.streamId) void rpc('lsp.stop', { stream_id: c.streamId }).catch(() => {})
  for (const m of monaco.editor.getModels()) {
    if (m.uri.scheme === 'file' && uriPath(m.uri).startsWith(c.root + '/') && lspLanguage[m.getLanguageId()] === c.language) void attachModel(m, c.root)
  }
}

/** 파일 변경을 언어 서버에 알린다. 새 프로젝트 파일(Cargo.toml 등)이면 서버를 다시 띄워 프로젝트를 다시 찾게 한다 */
export function notifyFilesChanged(paths: string[]) {
  for (const [key, c] of clients) {
    const mine = paths.filter((p) => p.startsWith(c.root + '/') && !p.includes('/target/') && !p.includes('/node_modules/'))
    if (mine.length === 0) continue
    if (mine.some((p) => MANIFESTS.includes(p.split('/').pop()!))) {
      window.clearTimeout(restartTimers.get(key))
      restartTimers.set(key, window.setTimeout(() => restartClient(key), 800))
      continue
    }
    void c.ready
      .then(() => c.notify('workspace/didChangeWatchedFiles', { changes: mine.slice(0, 200).map((p) => ({ uri: monaco.Uri.file(p).toString(), type: 2 })) }))
      .catch(() => {})
  }
}

/** 파일 모델이 열리면 해당 언어 서버를 (필요하면 띄우고) 붙인다 */
export async function attachModel(model: monaco.editor.ITextModel, root: string) {
  const language = lspLanguage[model.getLanguageId()]
  if (!language) return
  const key = `${root}|${language}`
  if (failed.has(key)) return
  let c = clients.get(key)
  if (!c) {
    c = new LspClient(root, language)
    clients.set(key, c)
    registerProviders(model.getLanguageId())
  }
  try {
    await c.ready
    c.open(model)
  } catch {
    clients.delete(key)
    failed.add(key)
  }
}

export function notifySaved(model: monaco.editor.ITextModel) {
  clientFor(model)?.saved(model)
}

// ---------------- 변환 ----------------

const toPos = (p: monaco.IPosition) => ({ line: p.lineNumber - 1, character: p.column - 1 })
const toRange = (r: Json): monaco.IRange => ({ startLineNumber: r.start.line + 1, startColumn: r.start.character + 1, endLineNumber: r.end.line + 1, endColumn: r.end.character + 1 })
const md = (c: Json): monaco.IMarkdownString[] => {
  if (!c) return []
  if (Array.isArray(c)) return c.flatMap(md)
  if (typeof c === 'string') return [{ value: c }]
  if (c.kind) return [{ value: c.kind === 'markdown' ? c.value : '```\n' + c.value + '\n```' }]
  if (c.language) return [{ value: '```' + c.language + '\n' + c.value + '\n```' }]
  return []
}

/** 다른 파일의 위치로 이동·미리보기 하려면 모델이 있어야 한다 */
async function ensureModel(uri: string) {
  const u = monaco.Uri.parse(uri)
  if (monaco.editor.getModel(u)) return u
  const r = await rpc<{ content: string | null }>('fs.read', { path: uriPath(u) }).catch(() => null)
  if (r?.content != null) {
    const { languageOf } = await import('./monaco')
    monaco.editor.createModel(r.content, languageOf(uriPath(u)), u)
  }
  return u
}

async function toLocations(res: Json): Promise<monaco.languages.Location[]> {
  if (!res) return []
  const arr = Array.isArray(res) ? res : [res]
  const out: monaco.languages.Location[] = []
  for (const l of arr) {
    const uri = l.targetUri ?? l.uri
    const range = l.targetSelectionRange ?? l.range
    out.push({ uri: await ensureModel(uri), range: toRange(range) })
  }
  return out
}

const kindMap: Record<number, monaco.languages.CompletionItemKind> = {}
{
  const K = monaco.languages.CompletionItemKind
  const order = [K.Text, K.Method, K.Function, K.Constructor, K.Field, K.Variable, K.Class, K.Interface, K.Module, K.Property, K.Unit, K.Value, K.Enum, K.Keyword, K.Snippet, K.Color, K.File, K.Reference, K.Folder, K.EnumMember, K.Constant, K.Struct, K.Event, K.Operator, K.TypeParameter]
  order.forEach((k, i) => (kindMap[i + 1] = k))
}

const registered = new Set<string>()

function registerProviders(languageId: string) {
  if (registered.has(languageId)) return
  registered.add(languageId)
  const L = monaco.languages
  const withClient = async <T>(model: monaco.editor.ITextModel, f: (c: LspClient) => Promise<T>): Promise<T | null> => {
    const c = clientFor(model)
    if (!c) return null
    try {
      await c.ready
    } catch {
      return null
    }
    c.flush(model)
    return f(c).catch(() => null)
  }
  const doc = (model: monaco.editor.ITextModel) => ({ uri: model.uri.toString() })

  L.registerHoverProvider(languageId, {
    provideHover: (model, position) =>
      withClient(model, async (c) => {
        const r = await c.request('textDocument/hover', { textDocument: doc(model), position: toPos(position) })
        return r ? { contents: md(r.contents), range: r.range ? toRange(r.range) : undefined } : null
      }),
  })
  L.registerCompletionItemProvider(languageId, {
    triggerCharacters: ['.', ':', '>', '"', '/', '<', '@', '('],
    provideCompletionItems: async (model, position) => {
      const r = await withClient(model, (c) => c.request('textDocument/completion', { textDocument: doc(model), position: toPos(position) }))
      const items: Json[] = Array.isArray(r) ? r : r?.items ?? []
      const word = model.getWordUntilPosition(position)
      const fallback = { startLineNumber: position.lineNumber, endLineNumber: position.lineNumber, startColumn: word.startColumn, endColumn: word.endColumn }
      return {
        incomplete: !!r?.isIncomplete,
        suggestions: items.slice(0, 500).map((it) => {
          const te = it.textEdit
          const range = te ? toRange(te.range ?? te.insert) : fallback
          return {
            label: it.label,
            kind: kindMap[it.kind] ?? monaco.languages.CompletionItemKind.Text,
            detail: it.detail,
            documentation: md(it.documentation)[0],
            insertText: te?.newText ?? it.insertText ?? it.label,
            insertTextRules: it.insertTextFormat === 2 ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet : undefined,
            range,
            sortText: it.sortText,
            filterText: it.filterText,
            additionalTextEdits: (it.additionalTextEdits ?? []).map((e: Json) => ({ range: toRange(e.range), text: e.newText })),
          }
        }),
      }
    },
  })
  L.registerDefinitionProvider(languageId, {
    provideDefinition: (model, position) =>
      withClient(model, async (c) => toLocations(await c.request('textDocument/definition', { textDocument: doc(model), position: toPos(position) }))),
  })
  L.registerReferenceProvider(languageId, {
    provideReferences: (model, position) =>
      withClient(model, async (c) =>
        toLocations(await c.request('textDocument/references', { textDocument: doc(model), position: toPos(position), context: { includeDeclaration: true } })),
      ),
  })
  L.registerRenameProvider(languageId, {
    provideRenameEdits: (model, position, newName) =>
      withClient(model, async (c) => {
        const r = await c.request('textDocument/rename', { textDocument: doc(model), position: toPos(position), newName })
        const edits: monaco.languages.IWorkspaceTextEdit[] = []
        const byUri: Record<string, Json[]> = { ...(r?.changes ?? {}) }
        for (const dc of r?.documentChanges ?? []) if (dc.textDocument) byUri[dc.textDocument.uri] = dc.edits
        // 다른 파일도 편집기 추적 모델로 연다 (추적 밖 모델에 적용하면 저장되지 않는다)
        const { loadForRefactor } = await import('./editors')
        for (const [uri, list] of Object.entries(byUri)) {
          const parsed = monaco.Uri.parse(uri)
          const u = parsed.scheme === 'file' ? await loadForRefactor(uriPath(parsed)).catch(() => ensureModel(uri)) : await ensureModel(uri)
          for (const e of list) edits.push({ resource: u, textEdit: { range: toRange(e.range), text: e.newText }, versionId: undefined })
        }
        return { edits }
      }) as Promise<monaco.languages.WorkspaceEdit & monaco.languages.Rejection>,
  })
  L.registerDocumentFormattingEditProvider(languageId, {
    provideDocumentFormattingEdits: (model, options) =>
      withClient(model, async (c) => {
        const r = await c.request('textDocument/formatting', { textDocument: doc(model), options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces } })
        return (r ?? []).map((e: Json) => ({ range: toRange(e.range), text: e.newText }))
      }),
  })
  L.registerDocumentSymbolProvider(languageId, {
    provideDocumentSymbols: (model) =>
      withClient(model, async (c) => {
        const r: Json[] = (await c.request('textDocument/documentSymbol', { textDocument: doc(model) })) ?? []
        const conv = (s: Json): monaco.languages.DocumentSymbol => ({
          name: s.name,
          detail: s.detail ?? '',
          kind: (s.kind ?? 13) - 1,
          tags: [],
          range: toRange(s.range ?? s.location.range),
          selectionRange: toRange(s.selectionRange ?? s.location.range),
          children: (s.children ?? []).map(conv),
        })
        return r.map(conv)
      }),
  })
  L.registerSignatureHelpProvider(languageId, {
    signatureHelpTriggerCharacters: ['(', ','],
    provideSignatureHelp: (model, position) =>
      withClient(model, async (c) => {
        const r = await c.request('textDocument/signatureHelp', { textDocument: doc(model), position: toPos(position) })
        if (!r?.signatures?.length) return null
        return {
          value: {
            activeSignature: r.activeSignature ?? 0,
            activeParameter: r.activeParameter ?? 0,
            signatures: r.signatures.map((s: Json) => ({
              label: s.label,
              documentation: md(s.documentation)[0],
              parameters: (s.parameters ?? []).map((p: Json) => ({ label: p.label, documentation: md(p.documentation)[0] })),
            })),
          },
          dispose: () => {},
        }
      }),
  })
}

function applyDiagnostics(p: Json) {
  const uri = monaco.Uri.parse(p.uri)
  const diags: Json[] = p.diagnostics ?? []
  const sev = [0, monaco.MarkerSeverity.Error, monaco.MarkerSeverity.Warning, monaco.MarkerSeverity.Info, monaco.MarkerSeverity.Hint]
  const model = monaco.editor.getModel(uri)
  if (model) {
    monaco.editor.setModelMarkers(
      model,
      'lsp',
      diags.map((d) => ({ ...toRange(d.range), severity: sev[d.severity ?? 1] ?? monaco.MarkerSeverity.Error, message: d.message, source: d.source, code: d.code ? String(d.code) : undefined })),
    )
  }
  useLsp.setState((s) => ({
    problems: {
      ...s.problems,
      [uriPath(uri)]: diags.map((d) => ({ path: uriPath(uri), line: d.range.start.line + 1, col: d.range.start.character, severity: d.severity ?? 1, message: d.message, source: d.source })),
    },
  }))
}

/** 자가 테스트용: 파일 모델에 대해 LSP 요청을 직접 보낸다 */
export async function debugRequest(path: string, method: string, params: Json): Promise<Json> {
  const model = monaco.editor.getModel(monaco.Uri.file(path))
  if (!model) throw new Error('no model')
  const c = clientFor(model)
  if (!c) throw new Error('no client')
  await c.ready
  c.flush(model)
  return c.request(method, { textDocument: { uri: model.uri.toString() }, ...params })
}
