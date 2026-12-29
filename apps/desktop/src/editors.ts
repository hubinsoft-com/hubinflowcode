// 열린 파일 모델 관리: 읽기·저장(etag 충돌)·외부 변경 반영·더티 상태
import type { DockviewGroupPanel } from 'dockview-react'
import { create } from 'zustand'
import { monaco, languageOf } from './monaco'
import { rpc } from './ipc'
import { useStore } from './store'
import { dockApi } from './dock'
import { attachModel, notifySaved } from './lsp'
import { activeWorkspace } from './store'

interface OpenFile {
  path: string
  model: monaco.editor.ITextModel
  etag: string
  savedVersion: number
  /** 디스크가 바뀌었는데 편집 중이라 반영하지 못함 */
  conflict: boolean
  viewState: monaco.editor.ICodeEditorViewState | null
  /** 저장하면 안 되는 파일의 사유 (바이너리·20MB 초과·UTF-8 아님). null이면 편집·저장 가능 */
  readOnly: string | null
}

interface ReadResult {
  content: string | null
  binary: boolean
  too_large: boolean
  etag: string
  /** 디스크의 바이트 수 */
  size: number
}

/** fs.read 결과 → 모델 텍스트와 읽기 전용 사유 */
function textOf(r: ReadResult): { text: string; readOnly: string | null } {
  if (r.binary) return { text: '// 바이너리 파일은 표시할 수 없습니다', readOnly: '바이너리 파일이라 저장할 수 없습니다' }
  if (r.too_large) return { text: '// 20MB가 넘는 파일은 열 수 없습니다', readOnly: '20MB가 넘는 파일이라 저장할 수 없습니다' }
  const text = r.content ?? ''
  // 데몬은 UTF-8이 아니면 손실 변환(U+FFFD)해서 준다. 그대로 저장하면 원래 글자가 사라진다.
  // 손실 변환이면 UTF-8 바이트 수가 디스크 크기와 달라진다 (U+FFFD가 원래 들어 있는 UTF-8 파일은 같으므로 편집할 수 있다).
  if (text.includes('\uFFFD') && new TextEncoder().encode(text).length !== r.size) {
    return { text, readOnly: 'UTF-8이 아닌 파일이라 저장하면 글자가 깨집니다 (읽기 전용)' }
  }
  return { text, readOnly: null }
}

const files = new Map<string, OpenFile>()
/** 열면서 이동할 위치 */
export const pendingReveal = new Map<string, { line: number; col?: number; len?: number }>()

/** 더티·충돌 표시용 반응 상태 */
export const useFileState = create<{
  dirty: Record<string, boolean>
  conflict: Record<string, boolean>
  readOnly: Record<string, string | null>
  bump: () => void
}>((set) => ({
  dirty: {},
  conflict: {},
  readOnly: {},
  bump: () => {
    const dirty: Record<string, boolean> = {}
    const conflict: Record<string, boolean> = {}
    const readOnly: Record<string, string | null> = {}
    for (const f of files.values()) {
      dirty[f.path] = f.model.getAlternativeVersionId() !== f.savedVersion
      conflict[f.path] = f.conflict
      readOnly[f.path] = f.readOnly
    }
    set({ dirty, conflict, readOnly })
  },
}))

const bump = () => useFileState.getState().bump()

export function panelIdForFile(path: string) {
  return `f:${path}`
}

export async function loadFile(path: string): Promise<OpenFile> {
  const existing = files.get(path)
  if (existing) return existing
  const r = await rpc<ReadResult>('fs.read', { path })
  // 읽는 사이 다른 호출이 이미 열었으면 그것을 쓴다 (편집 중인 모델을 덮지 않도록)
  const raced = files.get(path)
  if (raced) return raced
  const { text, readOnly } = textOf(r)
  const uri = monaco.Uri.file(path)
  // LSP(정의·참조)가 만든 추적 밖 모델은 그때의 내용이라 낡았을 수 있다 → 방금 읽은 내용으로 맞춘다
  const stale = monaco.editor.getModel(uri)
  if (stale && stale.getValue() !== text) stale.setValue(text)
  const model = stale ?? monaco.editor.createModel(text, languageOf(path), uri)
  const f: OpenFile = { path, model, etag: r.etag, savedVersion: model.getAlternativeVersionId(), conflict: false, viewState: null, readOnly }
  model.onDidChangeContent(() => bump())
  files.set(path, f)
  bump()
  // 언어 서버 연결 (워크스페이스 루트 기준)
  const ws = activeWorkspace(useStore.getState())
  const root = ws && path.startsWith(ws.path + '/') ? ws.path : path.slice(0, path.lastIndexOf('/'))
  void attachModel(model, root)
  return f
}

/**
 * 이름 바꾸기 등 여러 파일 편집의 대상 모델. 추적 모델로 열어야 저장·더티 표시가 된다.
 * 탭이 없는 파일은 보이지 않는 더티로 남지 않도록 편집이 적용되면 바로 저장한다 (VS Code files.refactoring.autoSave).
 */
export async function loadForRefactor(path: string): Promise<monaco.Uri> {
  const f = await loadFile(path)
  if (dockApi()?.getPanel(panelIdForFile(path)) || isDirty(path)) return f.model.uri
  const d = f.model.onDidChangeContent(() => {
    d.dispose()
    // 한 모델의 편집은 한 번에 적용된다 → 끝난 뒤 저장
    setTimeout(() => {
      if (isDirty(path)) void saveFile(path).catch((e) => useStore.getState().showToast(String(e)))
    }, 0)
  })
  // 편집이 적용되지 않으면(취소 등) 나중의 사용자 편집을 자동 저장하지 않도록 감시를 거둔다
  // 이름 바꾸기 편집이 늦게 와도(파일이 많거나 원격) 놓치지 않게 넉넉히 기다린다 — 첫 저장 뒤에는 바로 해제된다
  setTimeout(() => d.dispose(), 120_000)
  return f.model.uri
}

export function getOpenFile(path: string) {
  return files.get(path)
}

export function isDirty(path: string) {
  const f = files.get(path)
  return !!f && f.model.getAlternativeVersionId() !== f.savedVersion
}

/** 파일을 편집기 탭으로 연다. 편집기 그룹이 없으면 터미널 왼쪽에 만든다 (Code 레이아웃). */
/** 열 때 편집기로 포커스를 옮기지 않을 파일 (탐색기 한 번 클릭 — VS Code처럼 포커스는 탐색기에 남는다) */
export const keepFocusOnOpen = new Set<string>()

export async function openFile(path: string, reveal?: { line: number; col?: number; len?: number }, opts?: { preserveFocus?: boolean }) {
  const api = dockApi()
  if (!api) return
  if (reveal) pendingReveal.set(path, reveal)
  if (opts?.preserveFocus) keepFocusOnOpen.add(path)
  else keepFocusOnOpen.delete(path)
  await loadFile(path)
  const existing = api.getPanel(panelIdForFile(path))
  if (existing) {
    // 이미 활성 탭이면 편집기 effect가 다시 돌지 않으므로 플래그를 여기서 거둔다 (아니면 effect가 거둔다)
    if (api.activePanel === existing) keepFocusOnOpen.delete(path)
    existing.api.setActive()
    window.dispatchEvent(new CustomEvent('hfc-reveal', { detail: path }))
    if (!opts?.preserveFocus) window.dispatchEvent(new CustomEvent('hfc-focus-editor', { detail: path }))
    return
  }
  const editorPanel = api.panels.find((p) => p.id.startsWith('f:'))
  const title = path.split('/').pop()!
  if (editorPanel) {
    api.addPanel({ id: panelIdForFile(path), component: 'editor', title, params: { path }, position: { referenceGroup: editorPanel.group.id } })
  } else if (api.groups.length > 0) {
    api.addPanel({ id: panelIdForFile(path), component: 'editor', title, params: { path }, position: { referenceGroup: api.groups[0].id, direction: 'left' } })
  } else {
    api.addPanel({ id: panelIdForFile(path), component: 'editor', title, params: { path } })
  }
}

export function saveViewState(path: string, vs: monaco.editor.ICodeEditorViewState | null) {
  const f = files.get(path)
  if (f) f.viewState = vs
}

async function writeFile(f: OpenFile, force: boolean) {
  if (f.readOnly) throw new Error(f.readOnly)
  // 쓰는 동안 입력한 내용은 저장되지 않았으므로 보낸 시점의 버전을 기록한다
  const version = f.model.getAlternativeVersionId()
  const r = await rpc<{ etag: string }>('fs.write', { path: f.path, content: f.model.getValue(), if_etag: force ? null : f.etag })
  f.etag = r.etag
  f.savedVersion = version
  f.conflict = false
  bump()
  notifySaved(f.model)
}

/** 저장. 디스크가 바뀌었으면 VS Code처럼 비교·덮어쓰기·되돌리기를 묻는다. */
export async function saveFile(path: string) {
  const f = files.get(path)
  if (!f) return
  if (f.readOnly) {
    useStore.getState().showToast(f.readOnly)
    return
  }
  try {
    await writeFile(f, false)
  } catch (e) {
    if (!String(e).includes('changed on disk')) throw e
    resolveConflict(path)
  }
}

export function resolveConflict(path: string) {
  const f = files.get(path)
  if (!f) return
  const name = path.split('/').pop()
  useStore.getState().openQuick({
    placeholder: `'${name}' 파일이 디스크에서 변경되었습니다 (에이전트가 고쳤을 수 있음)`,
    items: [
      { id: 'compare', label: '비교', description: '디스크 버전 ↔ 내 편집', icon: 'diff' },
      { id: 'overwrite', label: '덮어쓰기', description: '내 편집으로 저장', icon: 'save' },
      { id: 'revert', label: '디스크 버전으로 되돌리기', description: '내 편집을 버림', icon: 'discard' },
    ],
    onAccept: (item) => {
      if (!item) return
      if (item.id === 'overwrite') void writeFile(f, true).catch((e) => useStore.getState().showToast(String(e)))
      else if (item.id === 'revert') void reloadFromDisk(f, true)
      else if (item.id === 'compare') void openDiskDiff(path)
    },
  })
}

async function reloadFromDisk(f: OpenFile, force: boolean) {
  const r = await rpc<ReadResult>('fs.read', { path: f.path })
  if (r.etag === f.etag && !force) return
  const dirty = f.model.getAlternativeVersionId() !== f.savedVersion
  if (dirty && !force) {
    f.conflict = true
    bump()
    return
  }
  const { text: content, readOnly } = textOf(r)
  f.readOnly = readOnly
  if (content !== f.model.getValue()) {
    // 전체 교체를 편집으로 넣어 실행 취소가 가능하게 한다
    f.model.pushEditOperations([], [{ range: f.model.getFullModelRange(), text: content }], () => null)
  }
  f.etag = r.etag
  f.savedVersion = f.model.getAlternativeVersionId()
  f.conflict = false
  bump()
}

/** 데몬 fs.changed → 열린 파일 갱신 */
export function onFsChanged(paths: string[]) {
  for (const p of paths) {
    const f = files.get(p)
    if (f) void reloadFromDisk(f, false).catch(() => {})
  }
}

/** 편집기 그룹 (없으면 활성 그룹) */
export function editorGroup() {
  const api = dockApi()
  if (!api) return undefined
  const active = api.activePanel
  if (active?.id.startsWith('f:')) return active.group
  return api.panels.find((p) => p.id.startsWith('f:'))?.group ?? api.activeGroup ?? undefined
}

/** 그룹 오른쪽에 붙은 그룹 (없으면 undefined) */
function rightNeighbor(ref: DockviewGroupPanel) {
  const r = ref.element.getBoundingClientRect()
  return dockApi()
    ?.groups.filter((g) => g !== ref)
    .map((g) => ({ g, b: g.element.getBoundingClientRect() }))
    .filter(({ b }) => b.left >= r.right - 2 && b.top < r.bottom && b.bottom > r.top)
    .sort((x, y) => x.b.left - y.b.left)[0]?.g
}

/**
 * 측면에서 열기: 편집기 그룹 오른쪽 그룹(없으면 새로 만든 그룹)에 연다.
 * 한 파일은 탭 하나로만 열리므로, 이미 다른 그룹에 있으면 그 탭을 보여 주고, 같은 그룹에 있으면 오른쪽으로 옮긴다.
 */
export async function openFileToSide(path: string) {
  const api = dockApi()
  if (!api) return
  await loadFile(path)
  const ref = editorGroup()
  if (!ref) return openFile(path)
  const id = panelIdForFile(path)
  const existing = api.getPanel(id)
  if (existing && existing.group !== ref) return existing.api.setActive()
  const g = rightNeighbor(ref) ?? api.addGroup({ referenceGroup: ref, direction: 'right' })
  if (existing) existing.api.moveTo({ group: g })
  else api.addPanel({ id, component: 'editor', title: path.split('/').pop()!, params: { path }, position: { referenceGroup: g.id } })
}

/** 비교 탭 때문에만 연 파일 (탭·더티가 없으면 비교 탭이 닫힐 때 정리) */
const compareOnly = new Set<string>()
let compareCleanup = false

export async function openCompare(original: string, modified: string) {
  const api = dockApi()
  if (!api) return
  for (const p of [original, modified]) if (!files.has(p)) compareOnly.add(p)
  if (!compareCleanup) {
    compareCleanup = true
    api.onDidRemovePanel((removed) => {
      if (!removed.id.startsWith('c:')) return
      const inUse = new Set((dockApi()?.panels ?? []).filter((x) => x.id.startsWith('c:')).flatMap((x) => x.id.slice(2).split('|')))
      for (const p of [...compareOnly]) {
        if (inUse.has(p)) continue
        compareOnly.delete(p)
        if (!dockApi()?.getPanel(panelIdForFile(p)) && !isDirty(p)) disposeFile(p)
      }
    })
  }
  const [a, b] = await Promise.all([loadFile(original), loadFile(modified)])
  const id = `c:${original}|${modified}`
  if (api.getPanel(id)) return api.getPanel(id)!.api.setActive()
  const ref = editorGroup()
  api.addPanel({
    id,
    component: 'diff',
    title: `${original.split('/').pop()} ↔ ${modified.split('/').pop()}`,
    params: { original: a.model.uri.toString(), modified: b.model.uri.toString() },
    position: ref ? { referenceGroup: ref.id } : undefined,
  })
}

/** 디스크 버전과 내 편집을 diff 탭으로 연다 */
export async function openDiskDiff(path: string) {
  const f = files.get(path)
  const api = dockApi()
  if (!f || !api) return
  const r = await rpc<{ content: string | null }>('fs.read', { path })
  const uri = monaco.Uri.parse(`hfc-disk:${path}`)
  const disk = monaco.editor.getModel(uri) ?? monaco.editor.createModel(r.content ?? '', languageOf(path), uri)
  disk.setValue(r.content ?? '')
  const id = `d:${path}`
  api.getPanel(id)?.api.close()
  api.addPanel({ id, component: 'diff', title: `${path.split('/').pop()} (디스크 ↔ 편집)`, params: { original: uri.toString(), modified: f.model.uri.toString() } })
}

/** 탭 닫기 전 확인 (더티면 저장/버리기/취소) */
export function confirmClose(path: string, close: () => void) {
  if (!isDirty(path)) {
    disposeFile(path)
    close()
    return
  }
  useStore.getState().openQuick({
    placeholder: `'${path.split('/').pop()}'의 변경 내용을 저장할까요?`,
    items: [
      { id: 'save', label: '저장', icon: 'save' },
      { id: 'discard', label: '저장 안 함', icon: 'discard' },
      { id: 'cancel', label: '취소', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id === 'save') void saveFile(path).then(() => (isDirty(path) ? null : (disposeFile(path), close())))
      else if (item?.id === 'discard') {
        disposeFile(path)
        close()
      }
    },
  })
}

export function disposeFile(path: string) {
  const f = files.get(path)
  if (!f) return
  // 이 모델을 보여 주는 비교 탭을 먼저 닫는다 (모델이 먼저 사라지면 diff 편집기가 빈 화면이 된다)
  const uri = f.model.uri.toString()
  for (const pnl of dockApi()?.panels ?? []) {
    const prm = pnl.params as { original?: string; modified?: string } | undefined
    if (pnl.id.startsWith('c:') && (prm?.original === uri || prm?.modified === uri)) pnl.api.close()
  }
  window.dispatchEvent(new CustomEvent('hfc-release-model', { detail: uri }))
  f.model.dispose()
  files.delete(path)
  bump()
}

/**
 * 파일·폴더가 옮겨졌을 때(이름 바꾸기·잘라내기) 열린 파일을 새 경로로 옮긴다.
 * 탭은 같은 그룹·같은 자리에 먼저 만들고 옛 탭을 닫는다 (그룹이 비어 사라지지 않게). 커서·스크롤과 저장 안 한 내용도 넘긴다.
 */
export async function pathMoved(from: string, to: string) {
  const api = dockApi()
  for (const p of [...files.keys()]) {
    if (p !== from && !p.startsWith(from + '/')) continue
    const next = to + p.slice(from.length)
    const old = files.get(p)!
    const panel = api?.getPanel(panelIdForFile(p))
    const dirtyText = isDirty(p) ? old.model.getValue() : null
    // 열린 편집기의 현재 커서·스크롤을 받아 둔다
    window.dispatchEvent(new CustomEvent('hfc-save-viewstate', { detail: p }))
    const viewState = old.viewState
    const f = await loadFile(next)
    if (dirtyText != null && f.model.getValue() !== dirtyText) f.model.setValue(dirtyText)
    f.viewState = viewState
    if (panel && api) {
      const wasActive = api.activePanel === panel
      const group = panel.group
      if (wasActive) keepFocusOnOpen.add(next) // 탐색기에서 바꾼 것이므로 포커스는 탐색기에 남긴다
      api.addPanel({
        id: panelIdForFile(next),
        component: 'editor',
        title: next.split('/').pop()!,
        params: { path: next },
        position: { referenceGroup: group.id, index: group.panels.indexOf(panel) },
        inactive: !wasActive,
      })
      panel.api.close()
    }
    disposeFile(p)
  }
}

export function openPaths() {
  return [...files.keys()]
}
