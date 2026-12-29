// 설치한 VS Code 확장의 기여를 적용한다: 색 테마(include 병합 → 기존 테마 가져오기), 파일 아이콘 테마(이름·확장자·언어 → 아이콘 data URL), 스니펫(Monaco 자동 완성)
import { create } from 'zustand'
import { rpc } from './ipc'
import { monaco, languageOf } from './monaco'
import { clearSavedTheme, importTheme, parseJsonc, savedThemeExtension, useTheme } from './theme'
import { useStore } from './store'

export interface Contribution {
  label: string
  kind?: string
  path: string
}

export interface Installed {
  id: string
  namespace: string
  name: string
  version: string
  display_name: string
  description: string
  dir: string
  icon: string | null
  themes: Contribution[]
  icon_themes: Contribution[]
  snippets: Contribution[]
  has_code: boolean
}

export interface SearchItem {
  namespace: string
  name: string
  version: string
  displayName: string
  description: string | null
  downloadCount: number | null
  icon: string | null
  verified: boolean | null
}

const toast = (m: string) => useStore.getState().showToast(m)
const dirOf = (p: string) => p.slice(0, p.lastIndexOf('/'))
/** "./a/../b.json" 같은 상대 경로를 기준 폴더에 붙인다 */
function resolve(base: string, rel: string) {
  const parts = `${base}/${rel}`.split('/')
  const out: string[] = []
  for (const p of parts) {
    if (p === '..') out.pop()
    else if (p !== '.' && p !== '') out.push(p)
  }
  return '/' + out.join('/')
}

async function readText(path: string): Promise<string> {
  const r = await rpc<{ content: string | null }>('fs.read', { path })
  if (r.content == null) throw new Error(`읽을 수 없음: ${path}`)
  return r.content
}

// ---------------- 색 테마 ----------------

/** VS Code 색 테마 파일을 include까지 합쳐 하나로 (colors는 덮어쓰기, tokenColors는 부모 다음 자식) */
export async function loadColorTheme(path: string, depth = 0): Promise<any> {
  const t = parseJsonc(await readText(path))
  let colors: Record<string, string> = {}
  let tokenColors: any[] = []
  if (typeof t.include === 'string' && depth < 5) {
    const parent = await loadColorTheme(resolve(dirOf(path), t.include), depth + 1)
    colors = { ...parent.colors }
    tokenColors = [...(parent.tokenColors ?? [])]
  }
  if (typeof t.tokenColors === 'string') {
    // 다른 JSON 파일을 가리키는 경우만 (tmTheme(plist)는 지원 안 함)
    if (t.tokenColors.endsWith('.json')) tokenColors.push(...((await loadColorTheme(resolve(dirOf(path), t.tokenColors), depth + 1)).tokenColors ?? []))
  } else if (Array.isArray(t.tokenColors)) tokenColors.push(...t.tokenColors)
  return { ...t, colors: { ...colors, ...(t.colors ?? {}) }, tokenColors }
}

const uiType = (ui?: string) => (ui === 'vs' || ui === 'hc-light' ? 'light' : ui === 'hc-black' ? 'hc' : 'dark')

/** extId: 테마를 준 확장 — 저장 파일에 적어 두었다가 그 확장을 지우면 기본 테마로 되돌린다 */
export async function applyColorTheme(c: Contribution, extId: string) {
  const t = await loadColorTheme(c.path)
  const merged = { ...t, name: c.label, type: uiType(c.kind), _hfcExtension: extId }
  delete merged.include
  await importTheme(JSON.stringify(merged, null, 2))
  toast(`색 테마: ${c.label}`)
}

// ---------------- 파일 아이콘 테마 ----------------

interface IconThemeData {
  defs: Record<string, string>
  file?: string
  folder?: string
  folderExpanded?: string
  fileExtensions: Record<string, string>
  fileNames: Record<string, string>
  folderNames: Record<string, string>
  folderNamesExpanded: Record<string, string>
  languageIds: Record<string, string>
}

interface IconState {
  /** 선택한 아이콘 테마 "<확장 id>:<테마 id>" */
  active: string | null
  theme: IconThemeData | null
  /** 아이콘 파일 경로 → data URL */
  urls: Record<string, string>
}

const ICON_KEY = 'hfc.iconTheme'
export const useIcons = create<IconState>(() => ({ active: localStorage.getItem(ICON_KEY), theme: null, urls: {} }))

function lower(m: Record<string, string> | undefined) {
  const o: Record<string, string> = {}
  for (const [k, v] of Object.entries(m ?? {})) o[k.toLowerCase()] = v
  return o
}

async function loadIconTheme(path: string): Promise<IconThemeData> {
  const j = parseJsonc(await readText(path))
  const base = dirOf(path)
  // 밝은 테마면 light 구역으로 덮어쓴다
  const light = useTheme.getState().name && document.documentElement.style.colorScheme === 'light' ? j.light ?? {} : {}
  const pick = (k: string) => ({ ...(j[k] ?? {}), ...(light[k] ?? {}) })
  const defs: Record<string, string> = {}
  for (const [id, d] of Object.entries<any>(j.iconDefinitions ?? {})) if (typeof d?.iconPath === 'string') defs[id] = resolve(base, d.iconPath)
  return {
    defs,
    file: light.file ?? j.file,
    folder: light.folder ?? j.folder,
    folderExpanded: light.folderExpanded ?? j.folderExpanded,
    fileExtensions: lower(pick('fileExtensions')),
    fileNames: lower(pick('fileNames')),
    folderNames: lower(pick('folderNames')),
    folderNamesExpanded: lower(pick('folderNamesExpanded')),
    languageIds: pick('languageIds'),
  }
}

export async function setIconTheme(ext: Installed | null, c: Contribution | null) {
  if (!ext || !c) {
    localStorage.removeItem(ICON_KEY)
    useIcons.setState({ active: null, theme: null })
    return
  }
  const theme = await loadIconTheme(c.path)
  const active = `${ext.id}:${c.kind ?? c.label}`
  localStorage.setItem(ICON_KEY, active)
  useIcons.setState({ active, theme })
  toast(`파일 아이콘 테마: ${c.label}`)
}

/** VS Code와 같은 순서: 파일 이름 → 확장자(긴 것부터) → 언어 → 기본 */
export function iconPathFor(t: IconThemeData, name: string, isDir: boolean, open = false): string | null {
  const n = name.toLowerCase()
  let id: string | undefined
  if (isDir) id = (open ? t.folderNamesExpanded[n] : undefined) ?? (open ? undefined : t.folderNames[n]) ?? (open ? t.folderExpanded ?? t.folder : t.folder)
  else {
    id = t.fileNames[n]
    const parts = n.split('.')
    for (let i = 1; !id && i < parts.length; i++) id = t.fileExtensions[parts.slice(i).join('.')]
    if (!id) {
      const lang = languageOf(name)
      if (lang && lang !== 'plaintext') id = t.languageIds[lang]
    }
    id ??= t.file
  }
  return (id && t.defs[id]) || null
}

// 아이콘 data URL은 한꺼번에 받아 둔다 (같은 틱에 요청된 것을 묶음)
const pending = new Set<string>()
let flush: number | undefined
export function requestIcon(path: string) {
  if (useIcons.getState().urls[path] || pending.has(path)) return
  pending.add(path)
  window.clearTimeout(flush)
  flush = window.setTimeout(async () => {
    const paths = [...pending]
    pending.clear()
    const got = await rpc<Record<string, string>>('ext.icons', { paths }).catch(() => ({}) as Record<string, string>)
    // 못 받은 것은 빈 값으로 표시해 다시 요청하지 않는다 (codicon으로 대신)
    const urls = { ...useIcons.getState().urls }
    for (const p of paths) urls[p] = got[p] ?? ''
    useIcons.setState({ urls })
  }, 16)
}

// ---------------- 스니펫 ----------------

let snippetDisposables: monaco.IDisposable[] = []
const monacoLang: Record<string, string> = { javascriptreact: 'javascript', typescriptreact: 'typescript', shellscript: 'shell', jsonc: 'json', 'objective-c': 'objective-c' }

async function registerSnippets(exts: Installed[]) {
  snippetDisposables.forEach((d) => d.dispose())
  snippetDisposables = []
  const byLang = new Map<string, monaco.languages.CompletionItem[]>()
  for (const e of exts) {
    for (const sn of e.snippets) {
      let j: any
      try {
        j = parseJsonc(await readText(sn.path))
      } catch {
        continue
      }
      for (const [name, s] of Object.entries<any>(j ?? {})) {
        const prefixes: string[] = Array.isArray(s?.prefix) ? s.prefix : typeof s?.prefix === 'string' ? [s.prefix] : []
        const body = Array.isArray(s?.body) ? s.body.join('\n') : typeof s?.body === 'string' ? s.body : null
        if (!body) continue
        // 언어가 없으면 스니펫의 scope("javascript,typescript")를, 그것도 없으면 모든 언어
        const langs: string[] = sn.label !== '*' ? [sn.label] : typeof s.scope === 'string' ? s.scope.split(',').map((x: string) => x.trim()) : ['*']
        for (const l of langs) {
          const lang = monacoLang[l] ?? l
          const list = byLang.get(lang) ?? []
          for (const p of prefixes)
            list.push({
              label: { label: p, description: name },
              kind: monaco.languages.CompletionItemKind.Snippet,
              insertText: body,
              insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
              documentation: s.description ? `${s.description}\n\n(${e.display_name})` : e.display_name,
              detail: `스니펫 · ${e.display_name}`,
              range: undefined as any,
            })
          byLang.set(lang, list)
        }
      }
    }
  }
  for (const [lang, items] of byLang) {
    const langs = lang === '*' ? monaco.languages.getLanguages().map((l) => l.id) : [lang]
    for (const l of langs)
      snippetDisposables.push(
        monaco.languages.registerCompletionItemProvider(l, {
          provideCompletionItems: (model, pos) => {
            const w = model.getWordUntilPosition(pos)
            const range = new monaco.Range(pos.lineNumber, w.startColumn, pos.lineNumber, w.endColumn)
            return { suggestions: items.map((it) => ({ ...it, range })) }
          },
        }),
      )
  }
  useExt.setState({ snippetCount: [...byLang.values()].reduce((a, b) => a + b.length, 0) })
}

// ---------------- 설치 목록 ----------------

interface ExtState {
  installed: Installed[]
  busy: Record<string, boolean>
  snippetCount: number
  refresh: () => Promise<void>
}

export const useExt = create<ExtState>((set) => ({
  installed: [],
  busy: {},
  snippetCount: 0,
  refresh: async () => {
    const installed = await rpc<Installed[]>('ext.list').catch(() => [] as Installed[])
    set({ installed })
    await registerSnippets(installed)
    // 지금 색 테마를 준 확장이 없어졌으면 (여기서·다른 창·CLI에서 제거) 기본 테마로 되돌린다
    const from = await savedThemeExtension()
    if (from && !installed.some((e) => e.id === from)) {
      await clearSavedTheme()
      toast('색 테마를 준 확장이 제거되어 기본 테마로 되돌렸습니다')
    }
    // 고른 아이콘 테마 다시 불러오기 (없어졌으면 해제)
    const active = useIcons.getState().active
    if (active) {
      const [id, tid] = [active.slice(0, active.indexOf(':')), active.slice(active.indexOf(':') + 1)]
      const ext = installed.find((e) => e.id === id)
      const c = ext?.icon_themes.find((t) => (t.kind ?? t.label) === tid)
      if (ext && c) useIcons.setState({ theme: await loadIconTheme(c.path).catch(() => null) })
      else void setIconTheme(null, null)
    }
  },
}))

export async function installExt(namespace: string, name: string) {
  const id = `${namespace}.${name}`
  useExt.setState((s) => ({ busy: { ...s.busy, [id]: true } }))
  try {
    const got = await rpc<Installed>('ext.install', { namespace, name })
    await useExt.getState().refresh()
    toast(`설치했습니다: ${got.display_name}`)
    return got
  } catch (e) {
    toast(`설치 실패: ${e}`)
    return null
  } finally {
    useExt.setState((s) => ({ busy: { ...s.busy, [id]: false } }))
  }
}

export async function uninstallExt(e: Installed) {
  await rpc('ext.uninstall', { id: e.id }).catch((err) => toast(`제거 실패: ${err}`))
  await useExt.getState().refresh()
}

/** 색 테마 고르기 (설치한 확장의 테마 전부 + 기본) */
export function pickColorTheme() {
  const s = useStore.getState()
  const all = useExt.getState().installed.flatMap((e) => e.themes.map((t) => ({ e, t })))
  if (all.length === 0) return s.showToast('설치한 색 테마가 없습니다 — Extensions에서 테마를 설치하세요')
  s.openQuick({
    placeholder: '색 테마 선택',
    items: [{ id: '-', label: '기본 (Dark)', icon: 'color-mode' }, ...all.map(({ e, t }, i) => ({ id: String(i), label: t.label, description: e.display_name, icon: 'symbol-color' }))],
    onAccept: async (item) => {
      if (!item) return
      if (item.id === '-') {
        const { clearSavedTheme } = await import('./theme')
        await clearSavedTheme()
        return
      }
      const { t } = all[Number(item.id)]
      await applyColorTheme(t, all[Number(item.id)].e.id).catch((err) => toast(`테마 적용 실패: ${err}`))
    },
  })
}

export function pickIconTheme() {
  const s = useStore.getState()
  const all = useExt.getState().installed.flatMap((e) => e.icon_themes.map((t) => ({ e, t })))
  if (all.length === 0) return s.showToast('설치한 파일 아이콘 테마가 없습니다 — Extensions에서 설치하세요')
  s.openQuick({
    placeholder: '파일 아이콘 테마 선택',
    items: [{ id: '-', label: '없음 (기본 아이콘)', icon: 'circle-slash' }, ...all.map(({ e, t }, i) => ({ id: String(i), label: t.label, description: e.display_name, icon: 'file-media' }))],
    onAccept: (item) => {
      if (!item) return
      if (item.id === '-') return void setIconTheme(null, null)
      const { e, t } = all[Number(item.id)]
      void setIconTheme(e, t).catch((err) => toast(`아이콘 테마 적용 실패: ${err}`))
    },
  })
}
