// VS Code 색 테마(JSON) 가져오기: 워크벤치 CSS 변수·Monaco 테마·터미널 ANSI 색에 적용하고 ~/.hfc/theme.json에 저장
import { create } from 'zustand'
import { monaco } from './monaco'
import { rpc } from './ipc'

type Colors = Record<string, string>

export interface TermTheme {
  [k: string]: string | undefined
}

export const defaultTerminal: TermTheme = {
  background: '#181818',
  foreground: '#cccccc',
  cursor: '#aeafad',
  selectionBackground: '#264f78',
  black: '#000000',
  red: '#cd3131',
  green: '#0dbc79',
  yellow: '#e5e510',
  blue: '#2472c8',
  magenta: '#bc3fbc',
  cyan: '#11a8cd',
  white: '#e5e5e5',
  brightBlack: '#666666',
  brightRed: '#f14c4c',
  brightGreen: '#23d18b',
  brightYellow: '#f5f543',
  brightBlue: '#3b8eea',
  brightMagenta: '#d670d6',
  brightCyan: '#29b8db',
  brightWhite: '#e5e5e5',
}

export const useTheme = create<{ name: string; terminal: TermTheme }>(() => ({ name: 'hfc-dark', terminal: defaultTerminal }))

/** VS Code 색 키 → 워크벤치 CSS 변수 (앞의 키가 우선) */
const cssMap: Record<string, string[]> = {
  '--bg': ['editorGroupHeader.tabsBackground', 'tab.inactiveBackground', 'editor.background'],
  '--bg-editor': ['editor.background'],
  '--bg-sidebar': ['sideBar.background', 'editor.background'],
  '--bg-activity': ['activityBar.background', 'sideBar.background'],
  '--bg-title': ['titleBar.activeBackground', 'editorGroupHeader.tabsBackground'],
  '--bg-status': ['statusBar.background'],
  '--bg-hover': ['list.hoverBackground'],
  '--bg-selected': ['list.activeSelectionBackground', 'list.inactiveSelectionBackground'],
  '--bg-input': ['input.background'],
  '--border': ['sideBar.border', 'panel.border', 'editorGroup.border', 'contrastBorder'],
  '--fg': ['foreground', 'editor.foreground'],
  '--fg-dim': ['descriptionForeground', 'sideBarSectionHeader.foreground'],
  '--fg-faint': ['editorLineNumber.foreground', 'disabledForeground'],
  '--accent': ['focusBorder', 'button.background', 'activityBarBadge.background'],
}

const termMap: Record<string, string> = {
  background: 'terminal.background',
  foreground: 'terminal.foreground',
  cursor: 'terminalCursor.foreground',
  selectionBackground: 'terminal.selectionBackground',
  black: 'terminal.ansiBlack',
  red: 'terminal.ansiRed',
  green: 'terminal.ansiGreen',
  yellow: 'terminal.ansiYellow',
  blue: 'terminal.ansiBlue',
  magenta: 'terminal.ansiMagenta',
  cyan: 'terminal.ansiCyan',
  white: 'terminal.ansiWhite',
  brightBlack: 'terminal.ansiBrightBlack',
  brightRed: 'terminal.ansiBrightRed',
  brightGreen: 'terminal.ansiBrightGreen',
  brightYellow: 'terminal.ansiBrightYellow',
  brightBlue: 'terminal.ansiBrightBlue',
  brightMagenta: 'terminal.ansiBrightMagenta',
  brightCyan: 'terminal.ansiBrightCyan',
  brightWhite: 'terminal.ansiBrightWhite',
}

/** 주석·끝 쉼표가 있는 JSONC를 읽는다 */
export function parseJsonc(text: string): any {
  let out = ''
  let inStr = false
  for (let i = 0; i < text.length; i++) {
    const c = text[i]
    if (inStr) {
      out += c
      if (c === '\\') out += text[++i] ?? ''
      else if (c === '"') inStr = false
    } else if (c === '"') {
      inStr = true
      out += c
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < text.length && text[i] !== '\n') i++
      out += '\n'
    } else if (c === '/' && text[i + 1] === '*') {
      i += 2
      while (i < text.length && !(text[i] === '*' && text[i + 1] === '/')) i++
      i++
    } else out += c
  }
  return JSON.parse(out.replace(/,(\s*[\]}])/g, '$1'))
}

const hex = (c?: string) => (c && /^#[0-9a-f]{3,8}$/i.test(c) ? c : undefined)

export function applyTheme(t: any) {
  const colors: Colors = t.colors ?? {}
  const type: string = t.type ?? (t.name?.toLowerCase().includes('light') ? 'light' : 'dark')
  const root = document.documentElement
  for (const [v, keys] of Object.entries(cssMap)) {
    const c = keys.map((k) => hex(colors[k])).find(Boolean)
    if (c) root.style.setProperty(v, c)
    else root.style.removeProperty(v)
  }
  root.style.colorScheme = type === 'light' ? 'light' : 'dark'
  // Monaco: 색은 그대로, 토큰 색은 textmate scope → Monaco 토큰(접두어 일치)
  const rules: monaco.editor.ITokenThemeRule[] = []
  for (const tc of t.tokenColors ?? []) {
    const scopes: string[] = Array.isArray(tc.scope) ? tc.scope : typeof tc.scope === 'string' ? tc.scope.split(',') : []
    const fg = hex(tc.settings?.foreground)?.replace('#', '')
    for (const sc of scopes) {
      if (!fg && !tc.settings?.fontStyle) continue
      rules.push({ token: sc.trim(), foreground: fg, fontStyle: tc.settings?.fontStyle })
    }
  }
  const mColors: Colors = {}
  for (const [k, v] of Object.entries(colors)) if (hex(v)) mColors[k] = v
  const name = 'hfc-user'
  monaco.editor.defineTheme(name, { base: type === 'light' ? 'vs' : type === 'hc' ? 'hc-black' : 'vs-dark', inherit: true, rules, colors: mColors })
  monaco.editor.setTheme(name)
  const term: TermTheme = { ...defaultTerminal }
  if (type === 'light') Object.assign(term, { background: '#ffffff', foreground: '#333333', cursor: '#333333', selectionBackground: '#add6ff' })
  for (const [k, key] of Object.entries(termMap)) if (hex(colors[key])) term[k] = colors[key]
  if (!colors['terminal.background'] && hex(colors['editor.background'])) term.background = colors['editor.background']
  useTheme.setState({ name: t.name ?? 'custom', terminal: term })
}

export function resetTheme() {
  const root = document.documentElement
  for (const v of Object.keys(cssMap)) root.style.removeProperty(v)
  root.style.colorScheme = 'dark'
  monaco.editor.setTheme('hfc-dark')
  useTheme.setState({ name: 'hfc-dark', terminal: defaultTerminal })
}

async function themePath() {
  const p = await rpc<{ home: string }>('config.paths')
  return `${p.home}/theme.json`
}

/** 시작 시 저장된 테마 적용 */
export async function loadSavedTheme() {
  try {
    const r = await rpc<{ content: string | null }>('fs.read', { path: await themePath() })
    if (r.content) applyTheme(parseJsonc(r.content))
  } catch {
    /* 저장된 테마 없음 */
  }
}

/** VS Code 테마 JSON 텍스트를 적용하고 저장한다 */
export async function importTheme(text: string) {
  const t = parseJsonc(text)
  applyTheme(t)
  await rpc('fs.write', { path: await themePath(), content: text })
  return t.name ?? 'custom'
}

/** 저장된 테마가 어느 확장에서 왔는지 (확장 테마가 아니면 null) */
export async function savedThemeExtension(): Promise<string | null> {
  try {
    const r = await rpc<{ content: string | null }>('fs.read', { path: await themePath() })
    return r.content ? (parseJsonc(r.content)._hfcExtension ?? null) : null
  } catch {
    return null
  }
}

export async function clearSavedTheme() {
  resetTheme()
  await rpc('fs.trash', { path: await themePath() }).catch(() => {})
}
