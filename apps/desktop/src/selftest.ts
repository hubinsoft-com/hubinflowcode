// GUI 자가 테스트: HFC_SELFTEST=<워크스페이스 경로>로 앱을 띄우면 주요 흐름을 실행하고 결과를 로그로 남긴 뒤 종료한다
import { invoke } from '@tauri-apps/api/core'
import { HOST, isRemote, rpc } from './ipc'
import { useStore } from './store'
import { dockApi } from './dock'
import { getOpenFile, isDirty, openFile, saveFile, useFileState } from './editors'
import { jumpToAttention } from './status'
import type { OpenResult } from './proto/OpenResult'
import type { SessionInfo } from './proto/SessionInfo'

const log = (m: string) => void invoke('frontend_log', { level: 'selftest', message: m })
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

async function until(what: string, f: () => boolean | Promise<boolean>, ms = 5000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (await f()) return
    await sleep(100)
  }
  throw new Error(`timeout: ${what}`)
}

export async function runSelftest(arg: string) {
  // HFC_SELFTEST=<경로>::<단어> 이면 이름에 그 단어가 든 단계만 돌린다 (첫 단계인 워크스페이스 열기는 항상)
  const [target, only] = arg.split('::')
  // 다른 컴퓨터로 바꾼 뒤(창을 다시 불러옴)에는 이어지는 단계만 돈다
  const phase = sessionStorage.getItem(PHASE)
  if (phase) return runRemotePhase(phase)
  let failed = 0
  let first = true
  const step = async (name: string, f: () => Promise<void>) => {
    if (only && !first && !name.includes(only)) return
    first = false
    try {
      await f()
      log(`PASS ${name}`)
    } catch (e) {
      failed++
      log(`FAIL ${name}: ${e}`)
    }
  }
  await sleep(1500)
  const file = `${target}/src/main.rs`
  let wsPath = ''

  await step('open workspace via daemon', async () => {
    const r = await rpc<OpenResult>('open', { path: target, target: 'none' })
    // 지난 실행의 레이아웃이 섞이지 않게 비우고 시작한다
    await rpc('workspace.layout.set', { workspace_id: r.workspace.id, layout: '' })
    await useStore.getState().refresh()
    useStore.getState().setActiveWorkspace(r.workspace.id)
    wsPath = r.workspace.path
    await until('dock has panels', () => (dockApi()?.panels.length ?? 0) > 0)
  })

  await step('terminal tab attached and echoes', async () => {
    const p = dockApi()!.panels.find((x) => (x.params as any)?.sessionId != null)!
    const sid = (p.params as any).sessionId as number
    await rpc('session.send_text', { session_id: sid, text: 'echo selftest-한글', submit: true })
    await until('echo on screen', async () => (await rpc<{ text: string }>('session.read', { session_id: sid })).text.includes('selftest-한글\n'))
  })

  await step('open file at line in Monaco (editor group left of terminal)', async () => {
    await openFile(file, { line: 2 })
    await until('model loaded', () => !!getOpenFile(file))
    const f = getOpenFile(file)!
    if (!f.model.getValue().includes('안녕')) throw new Error('content mismatch')
    const api = dockApi()!
    const ep = api.getPanel(`f:${file}`)!
    if (!ep) throw new Error('no editor panel')
    if (api.groups.length < 2) throw new Error(`expected split groups, got ${api.groups.length}`)
  })

  await step('external change reloads clean buffer', async () => {
    const r = await rpc<{ etag: string }>('fs.read', { path: file })
    await rpc('fs.write', { path: file, content: 'fn main() {\n    println!("에이전트 수정");\n}\n', if_etag: r.etag })
    await until('model updated', () => getOpenFile(file)!.model.getValue().includes('에이전트 수정'))
    if (isDirty(file)) throw new Error('should be clean after reload')
  })

  await step('external change on dirty buffer → conflict, not overwritten', async () => {
    const f = getOpenFile(file)!
    f.model.pushEditOperations([], [{ range: f.model.getFullModelRange(), text: '// 내 편집\n' }], () => null)
    await until('dirty', () => isDirty(file))
    await sleep(50)
    const disk = await rpc<{ etag: string }>('fs.read', { path: file })
    await rpc('fs.write', { path: file, content: '// agent again\n', if_etag: disk.etag })
    await until('conflict flagged', () => !!useFileState.getState().conflict[file])
    if (!f.model.getValue().includes('내 편집')) throw new Error('user edit lost')
    // 저장 시도 → 충돌 질문이 뜬다
    await saveFile(file)
    await until('conflict prompt', () => !!useStore.getState().quick)
    useStore.getState().openQuick(null)
    const on = await rpc<{ content: string }>('fs.read', { path: file })
    if (on.content !== '// agent again\n') throw new Error('disk overwritten without consent')
  })

  await step('quick open finds file', async () => {
    const hits = await rpc<string[]>('files.find', { root: wsPath, query: 'mainrs' })
    if (hits[0] !== 'src/main.rs') throw new Error(JSON.stringify(hits))
  })

  await step('search finds text with UTF-16 ranges', async () => {
    const r = await rpc<{ files: { path: string; matches: { ranges: [number, number][] }[] }[] }>('search', { root: wsPath, pattern: 'agent again' })
    if (r.files[0]?.path !== 'src/main.rs') throw new Error(JSON.stringify(r))
  })

  await step('attention jump focuses blocked agent', async () => {
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: useStore.getState().activeWorkspaceId, argv: ['/bin/sh', '-c', 'sleep 60'] })
    await rpc('hook.report', { session_id: s.id, agent: 'claude', event: 'PermissionRequest', payload: {} })
    await useStore.getState().refresh()
    await jumpToAttention()
    await until('panel active', () => (dockApi()?.activePanel?.params as any)?.sessionId === s.id)
    await rpc('session.close', { session_id: s.id })
  })

  await step('layout persists across workspace switch', async () => {
    const id = useStore.getState().activeWorkspaceId!
    useStore.getState().setActiveWorkspace(null)
    await sleep(600)
    useStore.getState().setActiveWorkspace(id)
    await until('editor restored', () => !!dockApi()?.getPanel(`f:${file}`), 4000)
  })

  await step('user keybindings.json (VS Code format) remaps keys', async () => {
    const p = await rpc<{ keybindings: string }>('config.paths')
    await rpc('fs.write', { path: p.keybindings, content: '[\n  // 주석 허용\n  { "key": "cmd+alt+t", "command": "hfc.newTerminal" },\n]\n' })
    const { loadUserKeybindings } = await import('./commands')
    await loadUserKeybindings()
    const before = useStore.getState().sessions.length
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 't', code: 'KeyT', metaKey: true, altKey: true, bubbles: true }))
    await until('new terminal spawned', async () => (await rpc<SessionInfo[]>('session.list')).length > before)
    await rpc('fs.trash', { path: p.keybindings })
  })

  await step('LSP (clangd): diagnostics, hover, cross-file definition', async () => {
    const { useLsp, debugRequest } = await import('./lsp')
    const dir = `${wsPath}/lsp`
    await rpc('fs.write', { path: `${dir}/util.h`, content: '/* 두 수를 더한다 */\nint add(int a, int b);\n' })
    await rpc('fs.write', { path: `${dir}/util.c`, content: '#include "util.h"\nint add(int a, int b) { return a + b; }\n' })
    await rpc('fs.write', { path: `${dir}/main.c`, content: '#include "util.h"\nint main(void) { int x = add(1, 2); return x + missing; }\n' })
    const main = `${dir}/main.c`
    await openFile(main)
    await until('diagnostic for missing', () => (useLsp.getState().problems[main] ?? []).some((p) => p.message.includes('missing')), 20000)
    const hover = await debugRequest(main, 'textDocument/hover', { position: { line: 1, character: 26 } })
    if (!JSON.stringify(hover).includes('add')) throw new Error('hover: ' + JSON.stringify(hover))
    const def = await debugRequest(main, 'textDocument/definition', { position: { line: 1, character: 26 } })
    const uris = JSON.stringify(def)
    if (!uris.includes('util.')) throw new Error('definition: ' + uris)
    const status = Object.entries(useLsp.getState().servers).find(([k]) => k.endsWith('|c'))?.[1]
    if (!status?.includes('clangd')) throw new Error('status: ' + status)
  })

  for (const t of [
    { lang: 'typescript', server: 'typescript-language-server', dir: 'tsp', files: { 'util.ts': 'export function add(a: number, b: number): number {\n  return a + b;\n}\n', 'main.ts': "import { add } from './util';\nconst x: string = add(1, 2);\nconsole.log(x);\n", 'tsconfig.json': '{ "compilerOptions": { "strict": true } }\n' }, main: 'main.ts', pos: { line: 1, character: 19 }, expect: 'not assignable' },
    { lang: 'python', server: 'pyright', dir: 'pyp', files: { 'util.py': 'def add(a: int, b: int) -> int:\n    return a + b\n', 'main.py': 'from util import add\nx: str = add(1, 2)\nprint(x)\n' }, main: 'main.py', pos: { line: 1, character: 9 }, expect: 'str' },
  ]) {
    await step(`LSP (${t.server}): diagnostics, hover, cross-file definition`, async () => {
      const { useLsp, debugRequest } = await import('./lsp')
      const dir = `${wsPath}/${t.dir}`
      for (const [name, content] of Object.entries(t.files)) await rpc('fs.write', { path: `${dir}/${name}`, content })
      const main = `${dir}/${t.main}`
      await openFile(main)
      await until(`${t.lang} diagnostic`, () => (useLsp.getState().problems[main] ?? []).some((p) => p.message.includes(t.expect)), 60000)
      const hover = JSON.stringify(await debugRequest(main, 'textDocument/hover', { position: t.pos }))
      if (!hover.includes('add')) throw new Error('hover: ' + hover)
      const def = JSON.stringify(await debugRequest(main, 'textDocument/definition', { position: t.pos }))
      if (!def.includes('util.')) throw new Error('definition: ' + def)
    })
  }

  await step('LSP (rust-analyzer): hover & definition in a cargo project', async () => {
    const { useLsp, debugRequest } = await import('./lsp')
    const dir = `${wsPath}/ra`
    await rpc('fs.write', { path: `${dir}/Cargo.toml`, content: '[package]\nname = "ra_demo"\nversion = "0.1.0"\nedition = "2021"\n' })
    await rpc('fs.write', { path: `${dir}/src/main.rs`, content: '/// 두 수를 더한다\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\nfn main() {\n    let x = add(1, 2);\n    println!("{x}");\n}\n' })
    const main = `${dir}/src/main.rs`
    await openFile(main)
    await until('rust-analyzer ready', () => Object.entries(useLsp.getState().servers).some(([k, v]) => k.endsWith('|rust') && v.includes('rust-analyzer ✓')), 30000)
    let hover = ''
    await until(
      'hover on add (last: ' + hover.slice(0, 120) + ')',
      async () => {
        hover = JSON.stringify(await debugRequest(main, 'textDocument/hover', { position: { line: 6, character: 13 } }).catch(() => null))
        return hover.includes('fn add')
      },
      60000,
    )
    await until(
      'definition of add',
      async () => JSON.stringify(await debugRequest(main, 'textDocument/definition', { position: { line: 6, character: 13 } }).catch(() => null)).includes('"line":1'),
      30000,
    )
  })

  await step('missing language server degrades gracefully', async () => {
    const { useLsp } = await import('./lsp')
    // gopls가 설치되지 않은 환경을 전제로 한다
    await rpc('fs.write', { path: `${wsPath}/tool.go`, content: 'package main\n\nfunc main() {}\n' })
    await openFile(`${wsPath}/tool.go`)
    await until('go server status set', () => Object.entries(useLsp.getState().servers).some(([k, v]) => k.endsWith('|go') && v.startsWith('✗')), 15000)
  })

  await step('review: changes list, review tab, comment → agent', async () => {
    const { useReview, openReview, submitComments } = await import('./review')
    await rpc('fs.write', { path: `${wsPath}/src/main.rs`, content: 'fn main() {\n    let t = x.unwrap();\n}\n' })
    useReview.getState().setScope('uncommitted')
    await until('changed file listed', async () => {
      await useReview.getState().refresh()
      return useReview.getState().files.some((f) => f.path === 'src/main.rs')
    })
    openReview('src/main.rs')
    await until('review tab', () => !!dockApi()?.getPanel('r:src/main.rs'))
    const wsId = useStore.getState().activeWorkspaceId!
    // 기존 초안 정리 후 코멘트 1개
    for (const c of useReview.getState().comments.filter((c) => c.state === 'draft')) await rpc('comment.delete', { id: c.id })
    await rpc('comment.add', { workspace_id: wsId, path: 'src/main.rs', line_start: 2, line_end: 2, quote: '    let t = x.unwrap();', body: 'unwrap 대신 ? 사용' })
    await useReview.getState().refresh()
    // 이 워크스페이스의 에이전트를 하나만 남긴다
    for (const s of (await rpc<SessionInfo[]>('session.list')).filter((s) => s.workspace_id === wsId && s.kind === 'agent')) await rpc('session.close', { session_id: s.id })
    const agent = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, kind: 'agent', argv: ['/bin/sh', '-c', "printf '\\033[?2004h'; cat"] })
    await useStore.getState().refresh()
    submitComments()
    await until('agent received comments', async () => (await rpc<{ text: string }>('session.read', { session_id: agent.id })).text.includes('unwrap 대신 ? 사용'))
    await until('marked sent', async () => {
      await useReview.getState().refresh()
      return useReview.getState().comments.filter((c) => c.state === 'draft').length === 0
    })
    await rpc('session.close', { session_id: agent.id })
  })

  await step('services: trust, start, ready, view shows state', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    await rpc('fs.write', {
      path: `${wsPath}/hfc.toml`,
      // 실행마다 명령이 달라 해시가 바뀌므로 항상 미승인 상태에서 시작한다
      content: `[ports]\nnames = ["web"]\n\n[services.web]\ncommand = "python3 -m http.server \${HFC_PORT_WEB} --bind 127.0.0.1 # run ${Date.now()}"\nready = { http = "http://127.0.0.1:\${HFC_PORT_WEB}/" }\n`,
    })
    const t = await rpc<{ trusted: boolean; hash: string }>('repo.trust_status', { workspace_id: wsId })
    if (t.trusted) throw new Error('should not be trusted before approval')
    const { approveAndSetup } = await import('./components/PortsView')
    await approveAndSetup(wsId, t.hash)
    await rpc('service.start', { workspace_id: wsId, name: 'web' })
    useStore.getState().setView('ports')
    await until('ready in view', () => document.querySelector('.ports-view')?.textContent?.includes('ready') ?? false, 15000)
    await rpc('service.stop', { workspace_id: wsId, name: 'web' })
    await rpc('fs.trash', { path: `${wsPath}/hfc.toml` })
  })

  await step('this-turn review & checkpoint restore', async () => {
    const { useReview, listCheckpoints } = await import('./review')
    const wsId = useStore.getState().activeWorkspaceId!
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', '-c', 'sleep 60'] })
    // 앞 단계가 만든 체크포인트가 있고 최대 50개만 보관하므로, 가장 최근 시각이 바뀔 때까지 기다린다
    const before = (await listCheckpoints())[0]?.created_ms ?? 0
    await rpc('fs.write', { path: `${wsPath}/before-turn.txt`, content: `${Date.now()}\n` })
    await rpc('hook.report', { session_id: s.id, agent: 'claude', event: 'UserPromptSubmit', payload: {} })
    await until('turn checkpoint created', async () => ((await listCheckpoints())[0]?.created_ms ?? 0) > before)
    await rpc('fs.write', { path: `${wsPath}/turn-file.txt`, content: 'made this turn\n' })
    useReview.getState().setScope('turn')
    await until('turn scope shows new file', async () => {
      await useReview.getState().refresh()
      return useReview.getState().files.some((f) => f.path === 'turn-file.txt')
    })
    const [cp] = await listCheckpoints()
    await rpc('checkpoint.restore', { workspace_id: wsId, commit: cp.commit, paths: ['turn-file.txt'] })
    const gone = await rpc('fs.read', { path: `${wsPath}/turn-file.txt` }).then(() => false).catch(() => true)
    if (!gone) throw new Error('turn file not removed by restore')
    await rpc('session.close', { session_id: s.id })
    useReview.getState().setScope('uncommitted')
  })

  await step('VS Code theme JSON import (JSONC) applies to workbench, Monaco, terminal', async () => {
    const { importTheme, clearSavedTheme, useTheme } = await import('./theme')
    const json = `{
      // 주석 허용
      "name": "Selftest Light", "type": "light",
      "colors": { "editor.background": "#fdf6e3", "sideBar.background": "#eee8d5", "terminal.ansiRed": "#dc322f", },
      "tokenColors": [ { "scope": ["comment"], "settings": { "foreground": "#93a1a1", "fontStyle": "italic" } } ]
    }`
    const name = await importTheme(json)
    if (name !== 'Selftest Light') throw new Error(name)
    const bg = getComputedStyle(document.documentElement).getPropertyValue('--bg-editor').trim()
    if (bg !== '#fdf6e3') throw new Error('css var ' + bg)
    if (useTheme.getState().terminal.red !== '#dc322f') throw new Error('terminal red')
    await clearSavedTheme()
    if (getComputedStyle(document.documentElement).getPropertyValue('--bg-editor').trim() !== '#181818') throw new Error('reset failed')
  })

  await step('schedules section lists, pauses and removes', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const r = await rpc<{ id: number }>('schedule.add', { kind: 'schedule', cron: '0 3 * * *', profile: 'claude', prompt: 'nightly', workspace_id: wsId })
    useStore.getState().setView('workspaces')
    await until('section shows schedule', () => document.querySelector('.sched-box:not(.procs-box)')?.textContent?.includes('0 3 * * *') ?? false)
    await rpc('schedule.enable', { id: r.id, enabled: false })
    await until('paused shown', () => document.querySelector('.sched-box:not(.procs-box)')?.textContent?.includes('일시정지') ?? false)
    await rpc('schedule.remove', { id: r.id })
    await until('removed', () => !document.querySelector('.sched-box:not(.procs-box)'))
  })

  await step('sidebar closes a session via × button and via right-click menu', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const { openSessionPanel, panelId } = await import('./dock')
    const { dockApi } = await import('./dock')
    if (useStore.getState().activeView !== 'workspaces' || !useStore.getState().sidebarVisible) useStore.setState({ activeView: 'workspaces', sidebarVisible: true })
    for (const how of ['button', 'menu'] as const) {
      const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', '-c', 'sleep 600'], name: `close-${how}` })
      await useStore.getState().refresh()
      openSessionPanel(s)
      await until('panel open', () => !!dockApi()?.getPanel(panelId(s.id)))
      const row = () => [...document.querySelectorAll('.tree-row.session')].find((r) => r.textContent?.includes(`close-${how}`)) as HTMLElement | undefined
      await until('row shown', () => !!row())
      if (how === 'button') {
        ;(row()!.querySelector('.tree-actions button') as HTMLButtonElement).click()
      } else {
        const r = row()!.getBoundingClientRect()
        row()!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 10, clientY: r.top + 5 }))
        await until('context menu', () => !!document.querySelector('.ctx-menu'))
        const item = [...document.querySelectorAll('.ctx-item')].find((b) => b.textContent?.startsWith('닫기')) as HTMLButtonElement
        item.click()
      }
      await until(`session removed (${how})`, async () => !(await rpc<SessionInfo[]>('session.list')).some((x) => x.id === s.id))
      await until(`panel closed (${how})`, () => !dockApi()?.getPanel(panelId(s.id)))
      await until(`row gone (${how})`, () => !row())
    }
  })

  await step('tab bar + adds an agent/terminal tab in that group', async () => {
    const { dockApi, panelId } = await import('./dock')
    const api = dockApi()!
    const group = api.groups.find((g) => g.panels.some((p) => p.id.startsWith('s:'))) ?? api.groups[0]
    const btn = group.element.querySelector('.tab-add') as HTMLButtonElement | null
    if (!btn) throw new Error('no + in tab bar')
    btn.click()
    await until('+ menu', () => !!document.querySelector('.ctx-menu'))
    const labels = [...document.querySelectorAll('.ctx-item span:first-child')].map((x) => x.textContent)
    if (!labels.includes('claude') || !labels.includes('터미널')) throw new Error('menu: ' + labels.join('|'))
    // 각 에이전트: 새로 → 이전 세션 이어서 → 권한 건너뛰기 → 권한 건너뛰기로 이어서
    for (const a of ['claude', 'codex']) {
      const want = [a, `${a} (이전 세션 이어서)`, `${a} (권한 건너뛰기)`, `${a} (권한 건너뛰기, 이전 세션 이어서)`]
      const i = labels.indexOf(a)
      if (labels.slice(i, i + 4).join('|') !== want.join('|')) throw new Error(`${a} items: ` + labels.join('|'))
    }
    const before = new Set(useStore.getState().sessions.map((x) => x.id))
    ;([...document.querySelectorAll('.ctx-item')].find((b) => b.textContent === '터미널') as HTMLButtonElement).click()
    await until('new session', () => useStore.getState().sessions.some((x) => !before.has(x.id)))
    const s = useStore.getState().sessions.find((x) => !before.has(x.id))!
    await until('tab opened in that group', () => dockApi()?.getPanel(panelId(s.id))?.group.id === group.id)
    await rpc('session.close', { session_id: s.id })
    dockApi()?.getPanel(panelId(s.id))?.api.close()
  })

  await step('sidebar renames a workspace (right-click, double-click, palette)', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const original = useStore.getState().workspaces.find((w) => w.id === wsId)!.name
    useStore.setState({ activeView: 'workspaces', sidebarVisible: true })
    const wsRow = () => [...document.querySelectorAll('.tree-row.ws')].find((r) => r.getAttribute('title') === wsPath) as HTMLElement | undefined
    const input = () => wsRow()?.querySelector('input.tree-edit') as HTMLInputElement | null
    const nameNow = () => useStore.getState().workspaces.find((w) => w.id === wsId)?.name
    const key = (k: string) => input()!.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }))
    await until('ws row', () => !!wsRow())

    // 우클릭 → 이름 바꾸기... → 입력 → ↩
    const r = wsRow()!.getBoundingClientRect()
    wsRow()!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 10, clientY: r.top + 5 }))
    await until('ws menu', () => !!document.querySelector('.ctx-menu'))
    const labels = [...document.querySelectorAll('.ctx-item span:first-child')].map((x) => x.textContent)
    if (labels[0] !== '이름 바꾸기...') throw new Error('ws menu: ' + labels.join('|'))
    ;([...document.querySelectorAll('.ctx-item')].find((b) => b.textContent?.startsWith('이름 바꾸기')) as HTMLButtonElement).click()
    await until('inline input', () => !!input())
    await sleep(100)
    if (document.activeElement !== input()) throw new Error('inline input lost focus')
    input()!.value = '  테스트 이름  '
    key('Enter')
    await until('renamed in store', () => nameNow() === '테스트 이름')
    await until('title bar shows new name', () => !!document.querySelector('.titlebar')?.textContent?.includes('테스트 이름'))
    await until('input closed', () => !input())

    // 더블클릭 → Esc는 취소, 100자 넘으면 ↩가 무시된다
    const dbl = () => (wsRow()!.querySelector('.tree-label') as HTMLElement).dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    dbl()
    await until('inline input (dblclick)', () => !!input())
    input()!.value = '취소될 이름'
    key('Escape')
    await until('input closed (esc)', () => !input())
    dbl()
    await until('inline input (dblclick 2)', () => !!input())
    input()!.value = 'x'.repeat(101)
    key('Enter')
    await sleep(300)
    if (!input()) throw new Error('too-long name was accepted')
    key('Escape')
    await until('input closed (too long)', () => !input())
    if (nameNow() !== '테스트 이름') throw new Error('name changed unexpectedly: ' + nameNow())

    // 명령 팔레트: 현재 이름이 미리 채워진 입력
    const { promptRenameWorkspace } = await import('./commands')
    promptRenameWorkspace()
    const q = useStore.getState().quick
    if (q?.value !== '테스트 이름' || !q.textOnly) throw new Error('palette prompt: ' + JSON.stringify(q?.value))
    useStore.getState().openQuick(null)
    q.onAccept(null, original)
    await until('restored', () => nameNow() === original)
  })

  await step('sidebar renames a project (right-click, double-click, palette)', async () => {
    const ws = useStore.getState().workspaces.find((w) => w.id === useStore.getState().activeWorkspaceId)!
    const pid = ws.project_id
    const proj = () => useStore.getState().projects.find((p) => p.id === pid)!
    const original = proj().name
    const root = proj().root
    useStore.setState({ activeView: 'workspaces', sidebarVisible: true })
    const row = () => [...document.querySelectorAll('.tree-row.project')].find((r) => r.getAttribute('title') === root) as HTMLElement | undefined
    const input = () => row()?.querySelector('input.tree-edit') as HTMLInputElement | null
    const key = (k: string) => input()!.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }))
    await until('project row', () => !!row())

    // 우클릭: 기본 메뉴(Reload) 대신 앱 메뉴
    const r = row()!.getBoundingClientRect()
    const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 10, clientY: r.top + 5 })
    row()!.dispatchEvent(ev)
    if (!ev.defaultPrevented) throw new Error('native context menu not suppressed')
    await until('project menu', () => !!document.querySelector('.ctx-menu'))
    ;([...document.querySelectorAll('.ctx-item')].find((b) => b.textContent?.startsWith('이름 바꾸기')) as HTMLButtonElement).click()
    await until('inline input', () => !!input())
    input()!.value = '  허브 프로젝트  '
    key('Enter')
    await until('renamed in store', () => proj().name === '허브 프로젝트')
    await until('title bar shows new name', () => !!document.querySelector('.titlebar')?.textContent?.includes('허브 프로젝트'))
    if (proj().root !== root) throw new Error('root changed')

    // 더블클릭 → Esc 취소
    ;(row()!.querySelector('.tree-label') as HTMLElement).dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    await until('inline input (dblclick)', () => !!input())
    input()!.value = '취소될 이름'
    key('Escape')
    await until('input closed', () => !input())
    if (proj().name !== '허브 프로젝트') throw new Error('esc renamed: ' + proj().name)

    // 명령 팔레트로 원래 이름 복원
    const { promptRenameProject } = await import('./commands')
    promptRenameProject()
    const q = useStore.getState().quick
    if (q?.value !== '허브 프로젝트' || !q.textOnly) throw new Error('palette prompt: ' + JSON.stringify(q?.value))
    useStore.getState().openQuick(null)
    q.onAccept(null, original)
    await until('restored', () => proj().name === original)
  })

  await step('explorer context menu matches VS Code and every item works', async () => {
    const { dockApi, panelId } = await import('./dock')
    const dir = `${wsPath}/ex`
    await rpc('fs.write', { path: `${dir}/a.txt`, content: 'alpha\n' })
    await rpc('fs.write', { path: `${dir}/b.txt`, content: 'beta\n' })
    await rpc('fs.create', { path: `${dir}/sub`, is_dir: true })
    useStore.setState({ activeView: 'explorer', sidebarVisible: true })
    const row = (name: string) => [...document.querySelectorAll('.explorer .tree-row.file')].find((r) => r.querySelector('.tree-label')?.textContent === name) as HTMLElement | undefined
    await until('ex folder row', () => !!row('ex'))
    row('ex')!.click()
    await until('a.txt row', () => !!row('a.txt'))
    const menuOn = async (el: Element) => {
      const r = el.getBoundingClientRect()
      el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 20, clientY: r.top + 5 }))
      await until('menu', () => !!document.querySelector('.ctx-menu'))
      return [...document.querySelectorAll('.ctx-menu > *')].map((x) => (x.classList.contains('ctx-sep') ? '-' : x.querySelector('span')!.textContent!))
    }
    const pick = async (label: string) => {
      const b = [...document.querySelectorAll('.ctx-item')].find((x) => x.querySelector('span')?.textContent === label) as HTMLButtonElement
      if (!b) throw new Error('no menu item ' + label)
      if (b.disabled) throw new Error('disabled ' + label)
      b.click()
      await until('menu closed', () => !document.querySelector('.ctx-menu'))
    }
    const exists = async (p: string) => (await rpc<{ content: string | null }>('fs.read', { path: p }).catch(() => ({ content: null }))).content != null
    const typeInto = async (name: string) => {
      await until('inline input', () => !!document.querySelector('.explorer input.tree-edit'))
      const inp = document.querySelector('.explorer input.tree-edit') as HTMLInputElement
      inp.value = name
      inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    }

    // 메뉴 구성 (파일·폴더·빈 곳)
    const fileMenu = await menuOn(row('a.txt')!)
    const wantFile = ['측면에서 열기', 'Finder에 표시', '통합 터미널에서 열기', '-', '비교를 위해 선택', '-', '잘라내기', '복사', '-', '경로 복사', '상대 경로 복사', '-', '이름 바꾸기...', '삭제']
    if (fileMenu.join('|') !== wantFile.join('|')) throw new Error('file menu: ' + fileMenu.join('|'))
    await pick('비교를 위해 선택')
    const folderMenu = await menuOn(row('sub')!)
    const wantFolder = ['새 파일...', '새 폴더...', 'Finder에 표시', '통합 터미널에서 열기', '-', '폴더에서 찾기...', '-', '잘라내기', '복사', '붙여넣기', '-', '경로 복사', '상대 경로 복사', '-', '이름 바꾸기...', '삭제']
    if (folderMenu.join('|') !== wantFolder.join('|')) throw new Error('folder menu: ' + folderMenu.join('|'))
    document.querySelector('.ctx-backdrop')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    const bg = document.querySelector('.explorer') as HTMLElement
    const bgMenu = await menuOn(bg)
    const wantBg = ['새 파일...', '새 폴더...', 'Finder에 표시', '통합 터미널에서 열기', '-', '폴더에서 찾기...', '-', '붙여넣기', '-', '경로 복사', '상대 경로 복사']
    if (bgMenu.join('|') !== wantBg.join('|')) throw new Error('background menu: ' + bgMenu.join('|'))
    document.querySelector('.ctx-backdrop')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))

    // 메뉴가 열린 채 다른 줄을 우클릭하면 그 줄의 메뉴로 바뀐다
    await menuOn(row('a.txt')!)
    {
      const r = row('sub')!.getBoundingClientRect()
      document.querySelector('.ctx-backdrop')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 20, clientY: r.top + 5 }))
      await until('menu for sub', () => [...document.querySelectorAll('.ctx-item span:first-child')].some((x) => x.textContent === '새 파일...'))
      const sel = document.querySelector('.explorer .tree-row.file.selected .tree-label')?.textContent
      if (sel !== 'sub') throw new Error('selected after re-right-click: ' + sel)
      // 키보드: 첫 항목에 포커스, ↓ 두 번 → 'Finder에 표시', Esc로 닫기
      if ((document.activeElement as HTMLElement)?.textContent !== '새 파일...') throw new Error('menu focus: ' + (document.activeElement as HTMLElement)?.textContent)
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
      if (!(document.activeElement as HTMLElement)?.textContent?.startsWith('Finder에 표시')) throw new Error('arrow nav: ' + (document.activeElement as HTMLElement)?.textContent)
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      await until('menu closed by Esc', () => !document.querySelector('.ctx-menu'))
      if (document.querySelector('.explorer input.tree-edit')) throw new Error('keys leaked to the tree')
    }

    // 선택 항목과 비교 → diff 탭
    if (!(await menuOn(row('b.txt')!)).includes('선택 항목과 비교')) throw new Error('compare with selected missing')
    await pick('선택 항목과 비교')
    await until('compare tab', () => !!dockApi()?.getPanel(`c:${dir}/a.txt|${dir}/b.txt`))

    // 복사 → 폴더(ex)에 붙여넣기 = "a copy.txt", 붙여넣은 파일이 열린다
    await menuOn(row('a.txt')!)
    await pick('복사')
    await menuOn(row('ex')!)
    await pick('붙여넣기')
    await until('a copy.txt', () => exists(`${dir}/a copy.txt`))
    await until('pasted file opened', () => !!dockApi()?.getPanel(`f:${dir}/a copy.txt`))

    // 폴더를 복사해 그 폴더 자신에 붙여넣으면 옆에 "sub copy"
    await menuOn(row('sub')!)
    await pick('복사')
    await menuOn(row('sub')!)
    await pick('붙여넣기')
    await until('sub copy', async () => (await rpc<{ name: string }[]>('fs.list', { path: dir })).some((x) => x.name === 'sub copy'))

    // 이름 검사: '..'와 이미 있는 이름은 입력칸 아래 오류, ↩ 무시, Esc 취소
    await menuOn(row('a.txt')!)
    await pick('이름 바꾸기...')
    await until('rename input', () => !!document.querySelector('.explorer input.tree-edit'))
    for (const bad of ['..', 'sub']) {
      const inp = document.querySelector('.explorer input.tree-edit') as HTMLInputElement
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(inp, bad)
      inp.dispatchEvent(new Event('input', { bubbles: true }))
      await until(`error for '${bad}'`, () => !!document.querySelector('.tree-edit-error'))
      inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await sleep(100)
      if (!document.querySelector('.explorer input.tree-edit')) throw new Error(`enter accepted invalid '${bad}'`)
    }
    document.querySelector('.explorer input.tree-edit')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    await until('rename cancelled', () => !document.querySelector('.explorer input.tree-edit'))
    if (!(await exists(`${dir}/a.txt`))) throw new Error('invalid rename touched the file')

    // 잘라내기 → 폴더에 붙여넣기 = 이동
    await menuOn(row('a copy.txt')!)
    await pick('잘라내기')
    await menuOn(row('sub')!)
    await pick('붙여넣기')
    await until('moved into sub', async () => (await exists(`${dir}/sub/a copy.txt`)) && !(await exists(`${dir}/a copy.txt`)))

    // 이름 바꾸기: 열린 탭이 같은 그룹·같은 자리에서 새 경로로 따라가고, 저장 안 한 내용도 따라간다. 이 파일을 쓰던 비교 탭은 닫힌다.
    await openFile(`${dir}/b.txt`)
    await until('b tab', () => !!dockApi()?.getPanel(`f:${dir}/b.txt`))
    const bGroup = dockApi()!.getPanel(`f:${dir}/b.txt`)!.group
    const bIndex = bGroup.panels.findIndex((x) => x.id === `f:${dir}/b.txt`)
    getOpenFile(`${dir}/b.txt`)!.model.setValue('beta edited\n')
    await menuOn(row('b.txt')!)
    await pick('이름 바꾸기...')
    await typeInto('c.txt')
    await until('renamed on disk', async () => (await exists(`${dir}/c.txt`)) && !(await exists(`${dir}/b.txt`)))
    await until('tab follows rename', () => !!dockApi()?.getPanel(`f:${dir}/c.txt`) && !dockApi()?.getPanel(`f:${dir}/b.txt`))
    const cPanel = dockApi()!.getPanel(`f:${dir}/c.txt`)!
    // 같은 그룹에 있던 비교 탭이 닫히면 그만큼 앞으로 당겨진다
    if (cPanel.group !== bGroup) throw new Error('renamed tab moved to another group')
    const cIndex = bGroup.panels.indexOf(cPanel)
    if (cIndex !== bIndex && cIndex !== bIndex - 1) throw new Error(`renamed tab index ${cIndex} (was ${bIndex})`)
    if (getOpenFile(`${dir}/c.txt`)?.model.getValue() !== 'beta edited\n' || !isDirty(`${dir}/c.txt`)) throw new Error('unsaved edits did not follow rename')
    if (dockApi()?.getPanel(`c:${dir}/a.txt|${dir}/b.txt`)) throw new Error('stale compare tab left open')
    await saveFile(`${dir}/c.txt`)

    // 펼친 폴더 이름을 바꿔도 펼친 채로 남는다
    if (!row('a copy.txt')) {
      row('sub')!.click()
      await until('sub expanded', () => !!row('a copy.txt'))
    }

    await menuOn(row('sub')!)
    await pick('이름 바꾸기...')
    await typeInto('sub2')
    await until('folder renamed and still expanded', () => !!row('sub2') && !!row('a copy.txt'))
    await menuOn(row('sub2')!)
    await pick('이름 바꾸기...')
    await typeInto('sub')
    await until('folder renamed back', () => !!row('sub') && !!row('a copy.txt'))

    // 새 파일 (폴더 메뉴) → 만들고 연다
    await menuOn(row('sub')!)
    await pick('새 파일...')
    await typeInto('new.ts')
    await until('new file created & opened', async () => (await exists(`${dir}/sub/new.ts`)) && !!dockApi()?.getPanel(`f:${dir}/sub/new.ts`))

    // 키보드: 선택 후 ↩ = 이름 바꾸기 입력
    // 한 번 클릭: 파일은 열리지만 포커스는 탐색기에 남는다 (VS Code와 같음)
    ;(document.querySelector('.explorer') as HTMLElement).focus()
    row('c.txt')!.click()
    await sleep(400)
    if (!document.activeElement?.closest('.explorer')) throw new Error('single click moved focus to ' + (document.activeElement as HTMLElement)?.className)
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    await until('enter starts rename', () => (document.querySelector('.explorer input.tree-edit') as HTMLInputElement | null)?.value === 'c.txt')
    document.querySelector('.explorer input.tree-edit')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    await until('rename cancelled', () => !document.querySelector('.explorer input.tree-edit'))

    // 폴더에서 찾기 → 검색 뷰의 포함 glob
    await menuOn(row('sub')!)
    await pick('폴더에서 찾기...')
    await until('search include', () => (document.querySelector('.search-glob') as HTMLInputElement | null)?.value === 'ex/sub/**')

    // 통합 터미널에서 열기 → 그 폴더에서 셸
    useStore.setState({ activeView: 'explorer', sidebarVisible: true })
    await until('sub row again (expansion kept)', () => !!row('sub'))
    const before = new Set(useStore.getState().sessions.map((x) => x.id))
    await menuOn(row('sub')!)
    await pick('통합 터미널에서 열기')
    await until('terminal session in sub', () => useStore.getState().sessions.some((x) => !before.has(x.id) && x.cwd === `${dir}/sub`))
    const term = useStore.getState().sessions.find((x) => !before.has(x.id))!
    await until('terminal tab', () => !!dockApi()?.getPanel(panelId(term.id)))
    await rpc('session.close', { session_id: term.id })

    // 삭제 → 확인창 (실제 휴지통을 건드리지 않게 취소한다)
    useStore.setState({ activeView: 'explorer', sidebarVisible: true })
    await until('c.txt row', () => !!row('c.txt'))
    await menuOn(row('c.txt')!)
    await pick('삭제')
    await until('delete confirm', () => !!useStore.getState().quick?.placeholder?.includes('c.txt'))
    useStore.getState().quick!.onAccept({ id: 'no', label: '' } as any, '')
    useStore.getState().openQuick(null)
    if (!(await exists(`${dir}/c.txt`))) throw new Error('cancel deleted the file')
  })

  // 한글 IME 조합 시뮬레이션: WKWebView의 composition 이벤트 경로로 xterm.js·Monaco·빠른 입력이 조합 글자를 올바르게 받는지
  // 실제 브라우저처럼 조합 글자를 기존 값 뒤(커서 위치)에 붙인다
  const compose = async (el: HTMLTextAreaElement | HTMLInputElement, steps: string[]) => {
    el.focus()
    const prefix = el.value
    el.setSelectionRange(prefix.length, prefix.length)
    el.dispatchEvent(new CompositionEvent('compositionstart', { data: '', bubbles: true }))
    for (const st of steps) {
      el.value = prefix + st
      el.setSelectionRange(el.value.length, el.value.length)
      el.dispatchEvent(new CompositionEvent('compositionupdate', { data: st, bubbles: true }))
      el.dispatchEvent(new InputEvent('input', { data: st, inputType: 'insertCompositionText', isComposing: true, bubbles: true }))
      await sleep(30)
    }
    const fin = steps[steps.length - 1]
    // 조합 중 Enter (isComposing=true): 앱이 이것으로 제출·전송하면 안 된다
    el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 229, isComposing: true, bubbles: true }))
    el.dispatchEvent(new CompositionEvent('compositionend', { data: fin, bubbles: true }))
    el.dispatchEvent(new InputEvent('input', { data: fin, inputType: 'insertFromComposition', bubbles: true }))
    await sleep(80)
  }

  await step('IME (simulated): xterm.js receives composed Hangul, Enter during composition is not sent', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', '-c', 'stty -echo; cat'] })
    await useStore.getState().refresh()
    const { openSessionPanel } = await import('./dock')
    openSessionPanel(s)
    await until('terminal mounted', () => !!document.querySelector('.dv-active-group .xterm-helper-textarea'))
    await sleep(500)
    const ta = document.querySelector('.dv-active-group .xterm-helper-textarea') as HTMLTextAreaElement
    // 진단: 터미널이 PTY로 보낸 입력을 기록한다
    const sent: string[] = []
    const { ptyTap } = await import('./ipc')
    ptyTap.fn = (sid, data) => sid === s.id && sent.push(data)
    await compose(ta, ['ㅎ', '하', '한'])
    await compose(ta, ['ㄱ', '그', '글'])
    // 조합이 끝난 뒤 Enter (조합 아님) → 줄 전송
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, bubbles: true }))
    let text = ''
    try {
      await until('cat echoed composed text', async () => {
        text = (await rpc<{ text: string }>('session.read', { session_id: s.id })).text
        return text.includes('한글')
      })
    } finally {
      ptyTap.fn = undefined
    }
    // 터미널이 PTY로 보낸 입력이 정확히 "한", "글", Enter 여야 한다 (중간 자모 없음, 조합 중 Enter 없음)
    if (sent.join('') !== '한글\r') throw new Error('pty input ' + JSON.stringify(sent))
    if (/ㅎ|하한|ㄱ|그글/.test(text)) throw new Error('intermediate jamo leaked: ' + JSON.stringify(text.trim()))
    if (text.split('한글').length > 2) throw new Error('duplicated: ' + JSON.stringify(text.trim()))
    await rpc('session.close', { session_id: s.id })
  })

  await step('IME (simulated): Hangul after Cmd+← (caret moved inside xterm textarea) is not replaced by old text', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', '-c', 'stty -echo; cat'] })
    await useStore.getState().refresh()
    const { openSessionPanel } = await import('./dock')
    openSessionPanel(s)
    await until('terminal mounted', () => !!document.querySelector('.dv-active-group .xterm-helper-textarea'))
    await sleep(500)
    const ta = document.querySelector('.dv-active-group .xterm-helper-textarea') as HTMLTextAreaElement
    const sent: string[] = []
    const { ptyTap } = await import('./ipc')
    ptyTap.fn = (sid, data) => sid === s.id && sent.push(data)
    try {
      ta.focus()
      // xterm은 Enter·Ctrl+C·붙여넣기·blur 때만 textarea를 비운다 → 앞서 친 글이 남아 있다
      ta.value = "'/Users/x/myapp' "
      ta.setSelectionRange(ta.value.length, ta.value.length)
      // Cmd+←: xterm이 처리하지 않으면(취소 안 하면) WebKit이 textarea 커서를 줄 처음으로 옮긴다
      const cmdLeft = new KeyboardEvent('keydown', { key: 'ArrowLeft', code: 'ArrowLeft', keyCode: 37, metaKey: true, bubbles: true, cancelable: true })
      ta.dispatchEvent(cmdLeft)
      if (!cmdLeft.defaultPrevented) ta.setSelectionRange(0, 0)
      await sleep(20)
      // 실제 WebKit처럼: 커서 위치에 조합 글자를 넣은 다음에 keydown(229)이 온다
      const composeAtCaret = async (steps: string[]) => {
        const pos = ta.selectionStart
        const before = ta.value.slice(0, pos)
        const after = ta.value.slice(ta.selectionEnd)
        ta.dispatchEvent(new CompositionEvent('compositionstart', { data: '', bubbles: true }))
        for (const st of steps) {
          ta.value = before + st + after
          ta.setSelectionRange(pos + st.length, pos + st.length)
          ta.dispatchEvent(new CompositionEvent('compositionupdate', { data: st, bubbles: true }))
          ta.dispatchEvent(new InputEvent('input', { data: st, inputType: 'insertCompositionText', isComposing: true, bubbles: true }))
          ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Process', keyCode: 229, isComposing: true, bubbles: true, cancelable: true }))
          await sleep(30)
        }
        const fin = steps[steps.length - 1]
        ta.dispatchEvent(new CompositionEvent('compositionend', { data: fin, bubbles: true }))
        ta.dispatchEvent(new InputEvent('input', { data: fin, inputType: 'insertFromComposition', bubbles: true }))
        await sleep(80)
      }
      await composeAtCaret(['ㅎ', '하', '한'])
      await composeAtCaret(['ㄱ', '그', '글'])
      await sleep(100)
      if (sent.join('') !== '한글') throw new Error('pty input ' + JSON.stringify(sent))
    } finally {
      ptyTap.fn = undefined
      await rpc('session.close', { session_id: s.id })
    }
  })

  await step('IME (simulated): Apple 2-set Korean inline input (insertText + insertReplacementText) sends whole syllables', async () => {
    const wsId = useStore.getState().activeWorkspaceId!
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', '-c', 'stty -echo; cat'] })
    await useStore.getState().refresh()
    const { openSessionPanel } = await import('./dock')
    openSessionPanel(s)
    await until('terminal mounted', () => !!document.querySelector('.dv-active-group .xterm-helper-textarea'))
    await sleep(500)
    const ta = document.querySelector('.dv-active-group .xterm-helper-textarea') as HTMLTextAreaElement
    const sent: string[] = []
    const { ptyTap } = await import('./ipc')
    ptyTap.fn = (sid, data) => sid === s.id && sent.push(data)
    // 실제 WKWebView + Apple 두벌식에서 기록한 순서: beforeinput → 값 바뀜 → input → keydown (조합 이벤트 없음)
    const edit = (inputType: string, data: string) => {
      ta.dispatchEvent(new InputEvent('beforeinput', { inputType, data, bubbles: true, cancelable: true }))
      ta.value = (inputType === 'insertReplacementText' ? ta.value.slice(0, -1) : ta.value) + data
      ta.dispatchEvent(new InputEvent('input', { inputType, data, bubbles: true }))
    }
    const key = async (key: string, keyCode: number) => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key, keyCode, bubbles: true, cancelable: true }))
      await sleep(40)
    }
    const expect = (want: string, when: string) => {
      if (sent.join('') !== want) throw new Error(`${when}: pty input ${JSON.stringify(sent)}, want ${JSON.stringify(want)}`)
    }
    try {
      ta.focus()
      edit('insertText', 'ㅇ')
      await key('ㅇ', 229)
      edit('insertReplacementText', '우')
      await key('ㅜ', 229)
      edit('insertReplacementText', '워')
      await key('ㅓ', 229)
      expect('', 'while composing')
      // 원 + ㅏ → 워나: 앞 글자를 되돌리고 새 글자를 시작한다
      edit('insertReplacementText', '원')
      await key('ㄴ', 229)
      edit('insertReplacementText', '워')
      edit('insertText', '나')
      await key('ㅏ', 229)
      expect('워', 'next syllable started')
      // Enter: 같은 글자로 확정한 뒤 실제 키가 온다
      edit('insertReplacementText', '나')
      await key('Enter', 13)
      expect('워나\r', 'after Enter')
      // 조합 중 포커스를 잃어도 글자가 사라지거나 두 번 가지 않는다
      edit('insertText', 'ㅎ')
      await key('ㅎ', 229)
      edit('insertReplacementText', '하')
      await key('ㅏ', 229)
      ta.dispatchEvent(new FocusEvent('blur'))
      await sleep(60)
      expect('워나\r하', 'after blur')
    } finally {
      ptyTap.fn = undefined
      await rpc('session.close', { session_id: s.id })
    }
  })

  // Monaco는 스크립트가 만든(isTrusted=false) 입력 이벤트를 처리하지 않아 이 방식으로 검증할 수 없다 — 실제 IME로 수동 확인.

  await step('IME (simulated): quick input ignores Enter while composing', async () => {
    let accepted: string | null = null
    useStore.getState().openQuick({ placeholder: 'ime', textOnly: true, onAccept: (_, t) => (accepted = t) })
    await until('quick input', () => !!document.querySelector('.quick input'))
    const inp = document.querySelector('.quick input') as HTMLInputElement
    // React는 setter를 가로채므로 네이티브 setter로 값을 넣는다
    const setVal = (v: string) => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(inp, v)
      inp.dispatchEvent(new Event('input', { bubbles: true }))
    }
    inp.focus()
    inp.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }))
    setVal('브랜치')
    inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229, isComposing: true, bubbles: true }))
    await sleep(50)
    if (accepted !== null) throw new Error('Enter during composition submitted the input')
    inp.dispatchEvent(new CompositionEvent('compositionend', { data: '치', bubbles: true }))
    inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', keyCode: 13, bubbles: true }))
    await until('accepted after composition', () => accepted === '브랜치')
  })

  await step('changes view (GitHub Desktop style): pick files, commit, history diff, discard', async () => {
    const { useGit } = await import('./git')
    // 앞 단계가 다른 워크스페이스로 바꿔 놓았을 수 있으므로 데모 워크스페이스로 돌아온다
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    const { whenLayoutLoaded } = await import('./dock')
    await whenLayoutLoaded(wsId)
    // 뷰를 다시 열어 '변경 사항' 탭에서 시작
    useStore.getState().setView('explorer')
    await sleep(50)
    useStore.setState({ sidebarVisible: true })
    useStore.getState().setView('changes')
    // 데모 저장소에는 이전 실행의 커밋이 남으므로 실행마다 다른 이름을 쓴다
    const run = Date.now()
    const A = `gh-a-${run}.txt`
    const B = `gh-b-${run}.txt`
    await rpc('fs.write', { path: `${wsPath}/${A}`, content: 'a\n' })
    await rpc('fs.write', { path: `${wsPath}/${B}`, content: 'b\n' })
    const row = (name: string) => [...document.querySelectorAll('.gh-changes .gh-file')].find((r) => r.textContent?.includes(name)) as HTMLElement | undefined
    try {
      await until('both files listed', async () => {
        await useGit.getState().refreshChanges()
        return !!row(A) && !!row(B)
      })
    } catch (e) {
      const g = useGit.getState()
      throw new Error(`${e} view=${useStore.getState().activeView} visible=${useStore.getState().sidebarVisible} ws=${g.wsId}/${wsId} files=${g.files.length} rows=${document.querySelectorAll('.gh-changes .gh-file').length}`)
    }
    const sync = await rpc<{ branch: string | null }>('git.sync_status', { workspace_id: wsId })
    await until('branch in header', () => document.querySelector('.gh-branch-name')?.textContent === (sync.branch ?? ''))

    // 전체 해제 → gh-a.txt만 체크
    const all = document.querySelector('.gh-list-head input') as HTMLInputElement
    if (!all.checked) all.click()
    all.click()
    await until('all unchecked', () => useGit.getState().excluded.size === useGit.getState().files.length)
    ;(row(A)!.querySelector('input') as HTMLInputElement).click()
    await until('one picked', () => document.querySelector('.gh-commit-btn')?.textContent?.includes('파일 1개를') ?? false)
    const setVal = (el: HTMLInputElement | HTMLTextAreaElement, v: string) => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!.call(el, v)
      el.dispatchEvent(new Event('input', { bubbles: true }))
    }
    setVal(document.querySelector('.gh-summary') as HTMLInputElement, 'gh pick')
    setVal(document.querySelector('.gh-desc') as HTMLTextAreaElement, 'desc line')
    await until('commit enabled', () => !(document.querySelector('.gh-commit-btn') as HTMLButtonElement).disabled)
    ;(document.querySelector('.gh-commit-btn') as HTMLButtonElement).click()
    await until('committed only gh-a.txt', () => !row(A) && !!row(B))
    const [head] = await rpc<{ hash: string; subject: string; body: string }[]>('git.log', { workspace_id: wsId, limit: 1 })
    if (head.subject !== 'gh pick' || head.body !== 'desc line') throw new Error('commit message ' + JSON.stringify(head))
    if ((document.querySelector('.gh-summary') as HTMLInputElement).value !== '') throw new Error('summary not cleared')

    // 기록: 커밋 펼치기 → 파일 → 읽기 전용 diff 탭
    ;(document.querySelectorAll('.gh-tabs button')[1] as HTMLButtonElement).click()
    await until('history shows commit', () => document.querySelector('.gh-commit-row .gh-commit-subject')?.textContent === 'gh pick')
    ;(document.querySelector('.gh-commit-row') as HTMLElement).click()
    const histFile = () => [...document.querySelectorAll('.gh-commit-detail .gh-file')].find((r) => r.textContent?.includes(A)) as HTMLElement | undefined
    await until('commit files', () => !!histFile())
    histFile()!.click()
    await until('commit diff tab', () => !!dockApi()?.getPanel(`g:${head.hash}:${A}`))

    // 변경 사항: 우클릭 → 변경 버리기 → 확인
    ;(document.querySelectorAll('.gh-tabs button')[0] as HTMLButtonElement).click()
    await until('changes tab again', () => !!row(B))
    const r = row(B)!.getBoundingClientRect()
    row(B)!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 20, clientY: r.top + 5 }))
    await until('file menu', () => !!document.querySelector('.ctx-menu'))
    ;([...document.querySelectorAll('.ctx-item')].find((b) => b.textContent?.startsWith('변경 버리기')) as HTMLButtonElement).click()
    await until('discard confirm', () => !!useStore.getState().quick?.placeholder?.includes(B))
    const q = useStore.getState().quick!
    useStore.getState().openQuick(null)
    q.onAccept({ id: 'yes', label: '' } as any, '')
    await until('discarded', async () => {
      await useGit.getState().refreshChanges()
      return !row(B)
    })
    const gone = await rpc('fs.read', { path: `${wsPath}/${B}` }).then(() => false).catch(() => true)
    if (!gone) throw new Error(`${B} still on disk`)
  })

  await step('sidebar width is resizable by dragging its edge (min, persist, double-click resets)', async () => {
    useStore.setState({ sidebarVisible: true })
    await until('sash', () => !!document.querySelector('.sidebar-sash'))
    const bar = () => document.querySelector('.sidebar') as HTMLElement
    const sash = () => document.querySelector('.sidebar-sash') as HTMLElement
    const dock = () => (document.querySelector('.editor-area') as HTMLElement).getBoundingClientRect().width
    const drag = async (dx: number) => {
      const x = bar().getBoundingClientRect().right
      sash().dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, clientX: x, pointerId: 1 }))
      window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: x + dx, pointerId: 1 }))
      window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, clientX: x + dx, pointerId: 1 }))
      await sleep(100)
    }
    sash().dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    await until('default width', () => Math.round(bar().getBoundingClientRect().width) === 280)
    const editorBefore = dock()
    await drag(120)
    if (Math.round(bar().getBoundingClientRect().width) !== 400) throw new Error('width after drag ' + bar().getBoundingClientRect().width)
    if (Math.abs(editorBefore - dock() - 120) > 2) throw new Error(`editor area did not shrink: ${editorBefore} → ${dock()}`)
    if (localStorage.getItem('hfc.sidebarWidth') !== '400') throw new Error('not persisted')
    if (document.body.classList.contains('sash-dragging')) throw new Error('drag state left on')
    await drag(-1000)
    if (Math.round(bar().getBoundingClientRect().width) !== 170) throw new Error('min width ' + bar().getBoundingClientRect().width)
    // 사이드바를 닫았다 열어도 너비 유지
    useStore.setState({ sidebarVisible: false })
    await sleep(50)
    useStore.setState({ sidebarVisible: true })
    await until('reopened', () => !!document.querySelector('.sidebar'))
    if (Math.round(bar().getBoundingClientRect().width) !== 170) throw new Error('width lost on reopen')
    sash().dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    await until('reset', () => Math.round(bar().getBoundingClientRect().width) === 280)
  })

  await step('extensions: install from registry, color theme (include), icon theme, snippet, uninstall', async () => {
    const ext = await import('./extensions')
    const { monaco } = await import('./monaco')
    const { clearSavedTheme } = await import('./theme')
    useStore.setState({ sidebarVisible: true })
    useStore.getState().setView('extensions')
    // 가짜 레지스트리(HFC_OPENVSX_URL=file://…)의 검색 결과 → 설치 버튼
    const item = () => [...document.querySelectorAll('.ext-item:not(.installed)')].find((e) => e.textContent?.includes('HFC Test Pack')) as HTMLElement | undefined
    await until('search result', () => !!item())
    ;(item()!.querySelector('button') as HTMLButtonElement).click()
    const inst = () => document.querySelector('.ext-item.installed') as HTMLElement | null
    await until('installed', () => !!inst()?.textContent?.includes('HFC Test Pack'))
    if (!inst()!.textContent!.includes('스니펫 (rust)')) throw new Error('summary: ' + inst()!.textContent)
    await until('result shows installed', () => !!item()?.textContent?.includes('설치됨'))

    // 색 테마: include한 부모 색 + 자식 덮어쓰기 + 토큰 색 둘 다
    ;([...inst()!.querySelectorAll('button')].find((b) => b.textContent === '색 테마') as HTMLButtonElement).click()
    await until('sidebar color from child', () => getComputedStyle(document.documentElement).getPropertyValue('--bg-sidebar').trim() === '#334455')
    const { home } = await rpc<{ home: string }>('config.paths')
    const saved = JSON.parse((await rpc<{ content: string }>('fs.read', { path: `${home}/theme.json` })).content)
    if (saved.colors['editor.background'] !== '#101820' || saved.tokenColors.length !== 2 || saved.name !== 'HFC Test Dark') throw new Error('merged theme ' + JSON.stringify(saved))

    // 아이콘 테마 → 탐색기 .rs 파일에 그림 아이콘
    ;([...inst()!.querySelectorAll('button')].find((b) => b.textContent === '아이콘') as HTMLButtonElement).click()
    await until('icon theme active', () => !!ext.useIcons.getState().theme)
    useStore.getState().setView('explorer')
    const srcRow = () => [...document.querySelectorAll('.tree-row')].find((r) => r.querySelector('.tree-label')?.textContent === 'src') as HTMLElement | undefined
    await until('src folder', () => !!srcRow())
    await until('folder icon image', () => !!srcRow()!.querySelector('img.file-icon'))
    if (!srcRow()!.querySelector('img.file-icon[src^="data:image/svg+xml;base64,"]')) throw new Error('icon not a data url')

    // 스니펫: main.rs에서 접두어로 자동 완성
    await openFile(`${wsPath}/src/main.rs`)
    const ed = () => monaco.editor.getEditors().find((e) => e.getModel()?.uri.path.endsWith('/src/main.rs') && e.getDomNode()?.isConnected)
    await until('editor', () => !!ed())
    const model = ed()!.getModel()!
    const original = model.getValue()
    const last = model.getLineCount()
    ed()!.executeEdits('selftest', [{ range: new monaco.Range(last, model.getLineMaxColumn(last), last, model.getLineMaxColumn(last)), text: '\nhfcsni' }])
    ed()!.setPosition({ lineNumber: model.getLineCount(), column: 7 })
    ed()!.focus()
    ed()!.trigger('selftest', 'editor.action.triggerSuggest', {})
    try {
      await until('snippet suggested', () => [...document.querySelectorAll('.suggest-widget .monaco-list-row')].some((r) => r.textContent?.includes('hfcsnip')))
    } finally {
      ed()!.trigger('selftest', 'hideSuggestWidget', {})
      model.setValue(original)
    }

    // 제거 → 아이콘 테마도 풀린다
    useStore.getState().setView('extensions')
    await until('installed again', () => !!inst())
    ;(inst()!.querySelector('button[title="제거"]') as HTMLButtonElement).click()
    await until('uninstalled', () => !inst())
    await until('icon theme cleared', () => ext.useIcons.getState().active === null)
    // 그 확장의 색 테마도 기본으로 돌아간다 (저장 파일도 지움)
    await until('color theme reverted', () => getComputedStyle(document.documentElement).getPropertyValue('--bg-sidebar').trim() !== '#334455')
    const left = await rpc<{ content: string | null }>('fs.read', { path: `${home}/theme.json` }).then((r) => r.content).catch(() => null)
    if (left) throw new Error('theme.json still there: ' + left.slice(0, 80))
    await clearSavedTheme()
  })

  await step('font size: cmd+shift+= / - / 0 change editor and terminal font', async () => {
    const zoom = await import('./zoom')
    const { monaco } = await import('./monaco')
    const { openSessionPanel } = await import('./dock')
    zoom.setFontSize(zoom.FONT_DEFAULT)
    await openFile(`${wsPath}/src/main.rs`)
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: useStore.getState().workspaces.find((w) => w.path === wsPath)!.id, argv: ['/bin/sh', '-c', 'sleep 30'] })
    await useStore.getState().refresh()
    openSessionPanel(s, 'right')
    await until('terminal', () => !!document.querySelector('.xterm'))
    const press = (code: string, key: string) => window.dispatchEvent(new KeyboardEvent('keydown', { code, key, metaKey: true, shiftKey: true, bubbles: true, cancelable: true }))
    const edSize = () => monaco.editor.getEditors().find((e) => e.getModel()?.uri.path.endsWith('/src/main.rs'))?.getOption(monaco.editor.EditorOption.fontSize)
    // 터미널: 글자가 커지면 같은 너비에 들어가는 칸 수(PTY cols)가 줄어든다
    const cols = async () => (await rpc<SessionInfo>('session.get', { session_id: s.id })).cols
    await sleep(500)
    const cols0 = await cols()
    press('Equal', '+')
    press('Equal', '+')
    await until('bigger', () => zoom.fontSize() === zoom.FONT_DEFAULT + 2 && edSize() === zoom.FONT_DEFAULT + 2)
    await until('terminal refit with fewer columns', async () => (await cols()) < cols0)
    if (localStorage.getItem('hfc.fontSize') !== String(zoom.FONT_DEFAULT + 2)) throw new Error('not persisted')
    press('Minus', '_')
    await until('smaller', () => zoom.fontSize() === zoom.FONT_DEFAULT + 1 && edSize() === zoom.FONT_DEFAULT + 1)
    press('Digit0', ')')
    await until('reset', () => zoom.fontSize() === zoom.FONT_DEFAULT && edSize() === zoom.FONT_DEFAULT)
    await until('terminal columns back', async () => (await cols()) === cols0)
    await rpc('session.close', { session_id: s.id })
  })

  await step('status bar shows Claude·ChatGPT plan usage (HFC_USAGE_FIXTURE)', async () => {
    // 데몬이 HFC_USAGE_FIXTURE의 가짜 API 응답을 정리해 상태 표시줄에 보인다 (실제 API는 부르지 않음)
    const item = (id: string) => document.querySelector<HTMLElement>(`.statusbar [data-usage="${id}"]`)
    await until('usage items', () => !!item('claude') && !!item('codex'), 8000)
    const c = item('claude')!
    const g = item('codex')!
    if (c.textContent !== 'Claude 82%') throw new Error(`claude text: ${c.textContent}`)
    if (!c.classList.contains('usage-warn')) throw new Error('82% should be a warning')
    if (!c.title.includes('주간 (Opus) 82%') || !c.title.includes('5시간 30%')) throw new Error(`claude title: ${c.title}`)
    if (g.textContent !== 'ChatGPT 95%' || !g.classList.contains('usage-crit')) throw new Error(`codex: ${g.textContent} ${g.className}`)
    if (!g.title.includes('ChatGPT (plus)') || !g.title.includes('후 재설정')) throw new Error(`codex title: ${g.title}`)
  })

  await step('workspaces: title + button, right-click project → delete (files kept, sessions end)', async () => {
    // setView는 이미 그 뷰면 사이드바를 접으므로 상태를 직접 맞춘다 (단계만 따로 돌릴 때)
    useStore.setState({ sidebarVisible: true, activeView: 'workspaces' })
    await until('+ button in title', () => !!document.querySelector('.sidebar-title-actions button[title^="새 워크스페이스"]'))
    // 지울 임시 프로젝트 (데모 저장소 옆 폴더)
    const tmpDir = `${wsPath}-rm-${Date.now()}`
    await rpc('fs.write', { path: `${tmpDir}/keep.txt`, content: 'keep\n' })
    const r = await rpc<OpenResult>('open', { path: tmpDir, target: 'none' })
    const sess = await rpc<SessionInfo>('session.spawn', { workspace_id: r.workspace.id, argv: ['/bin/sh', '-c', 'sleep 60'] })
    await useStore.getState().refresh()
    const row = () => [...document.querySelectorAll('.tree-row.project')].find((x) => x.getAttribute('title') === r.project.root) as HTMLElement | undefined
    await until('temp project row', () => !!row())
    const b = row()!.getBoundingClientRect()
    row()!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: b.left + 10, clientY: b.top + 5 }))
    await until('menu', () => !!document.querySelector('.ctx-menu'))
    ;([...document.querySelectorAll('.ctx-item')].find((x) => x.textContent?.startsWith('삭제')) as HTMLButtonElement).click()
    await until('confirm', () => !!useStore.getState().quick?.placeholder?.includes('세션 1개'))
    const q = useStore.getState().quick!
    useStore.getState().openQuick(null)
    q.onAccept({ id: 'yes', label: '' } as any, '')
    await until('row gone', () => !row())
    if (useStore.getState().projects.some((p) => p.id === r.project.id)) throw new Error('project still listed')
    const live = await rpc<SessionInfo[]>('session.list')
    if (live.some((x) => x.id === sess.id)) throw new Error('session not ended')
    const kept = await rpc<{ content: string }>('fs.read', { path: `${tmpDir}/keep.txt` })
    if (kept.content !== 'keep\n') throw new Error('file touched')
    await rpc('fs.trash', { path: tmpDir })
    // 데모 워크스페이스로 돌아온다
    useStore.getState().setActiveWorkspace(useStore.getState().workspaces.find((w) => w.path === wsPath)!.id)
  })

  await step('dropping Finder folders on the workspaces view registers new ones, ignores known ones and files', async () => {
    useStore.setState({ activeView: 'workspaces', sidebarVisible: true })
    const st = () => useStore.getState()
    const demo = st().workspaces.find((w) => w.path === wsPath)!.id
    st().setActiveWorkspace(demo)
    await until('sidebar', () => !!document.querySelector('.sidebar .tree'))
    const drop = async (paths: string[]) => {
      const r = document.querySelector('.sidebar')!.getBoundingClientRect()
      const phases = await invoke<number[]>('selftest_native_drop', { paths, x: r.left + r.width / 2, y: r.top + r.height / 2 })
      if (phases[2] === 0) throw new Error(`drop not accepted: ${JSON.stringify(phases)}`)
      await until('drop hint gone', () => !document.querySelector('.sidebar-drop'))
    }
    const base = `${wsPath}-drop-${Date.now()}`
    const dirs = [`${base}-a`, `${base}-나 다`]
    for (const d of dirs) await rpc('fs.write', { path: `${d}/keep.txt`, content: 'keep\n' })
    const added = () => st().projects.filter((p) => p.root.normalize('NFC').startsWith(base))

    // 새 폴더 두 개 + 이미 있는 워크스페이스 → 새 것만 등록하고 마지막 것을 연다
    const before = st().workspaces.length
    await drop([dirs[0], wsPath, dirs[1]])
    await until('two registered', () => added().length === 2 && st().workspaces.length === before + 2)
    await until('last one active', () => st().workspaces.find((w) => w.id === st().activeWorkspaceId)?.path.normalize('NFC') === dirs[1])

    // 이미 있는 워크스페이스(와 그 안의 폴더)만 → 목록도 보고 있던 워크스페이스도 그대로
    for (const p of [dirs[0], `${wsPath}/src`]) {
      st().setActiveWorkspace(demo)
      useStore.setState({ toast: null })
      await drop([p])
      await until('told already registered', () => !!st().toast?.includes('이미 등록된'))
      await st().refresh()
      if (st().workspaces.length !== before + 2) throw new Error('known folder registered again: ' + p)
      if (st().activeWorkspaceId !== demo) throw new Error('switched workspace on ignored drop: ' + p)
    }

    // 파일은 무시한다 (파일이 든 폴더를 등록하지 않는다)
    const lone = `${base}-file/x.txt`
    await rpc('fs.write', { path: lone, content: 'x\n' })
    await drop([lone])
    await sleep(500)
    await st().refresh()
    if (st().workspaces.length !== before + 2) throw new Error('file drop registered a workspace')

    for (const p of added()) await rpc('project.remove', { project_id: p.id })
    for (const d of [...dirs, `${base}-file`]) await rpc('fs.trash', { path: d })
    await st().refresh()
    st().setActiveWorkspace(demo)
  })

  await step('dropping files (Finder, explorer) on a terminal types their escaped full paths', async () => {
    const { openSessionPanel, panelId, whenLayoutLoaded } = await import('./dock')
    const { shellEscapePath } = await import('./components/TerminalView')
    if (shellEscapePath("/a b/c'd(1)&한글.txt") !== "/a\\ b/c\\'d\\(1\\)\\&한글.txt") throw new Error('escape: ' + shellEscapePath("/a b/c'd(1)&한글.txt"))
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    await whenLayoutLoaded(wsId)
    // cat은 받은 입력을 tty 에코로 화면에 보여 준다
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/cat'] })
    await useStore.getState().refresh()
    openSessionPanel(s)
    await until('tab', () => !!dockApi()?.getPanel(panelId(s.id))?.view.content.element.querySelector('.terminal-wrap'))
    await sleep(500)
    // Finder에서 끈 것처럼: 드래그 페이스트보드에 파일 URL 두 개, 웹뷰에는 Files 형식의 drop
    const files = [`${wsPath}/README.md`, `${wsPath}/드롭 테스트 (1).txt`]
    await invoke('selftest_set_dragged_files', { paths: files })
    const wrap = dockApi()!.getPanel(panelId(s.id))!.view.content.element.querySelector('.terminal-wrap') as HTMLElement
    const dt = new DataTransfer()
    dt.items.add(new File(['x'], 'README.md'))
    const over = new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt })
    wrap.dispatchEvent(over)
    if (!over.defaultPrevented) throw new Error('dragover with files not accepted')
    wrap.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }))
    const want = `${shellEscapePath(files[0])} ${shellEscapePath(files[1])} `
    // 한글은 NFC로 들어가야 한다 (macOS가 주는 NFD 그대로면 자모가 풀려 보임)
    await until('paths typed', async () => (await rpc<{ text: string }>('session.read', { session_id: s.id })).text.includes(want.trim()))

    // 탐색기 항목을 끌어 놓기: 페이스트보드가 아니라 끈 항목의 경로가 들어간다
    await invoke('selftest_set_dragged_files', { paths: ['/nope/should-not-be-used'] })
    // setView는 같은 보기면 사이드바를 접으므로 상태를 직접 정한다
    useStore.setState({ activeView: 'explorer', sidebarVisible: true })
    const target = `${wsPath}/tool.go`
    const row = () => document.querySelector<HTMLElement>(`.tree-row.file[title="${CSS.escape(target)}"]`)
    // 탐색기가 다시 읽히면 행 요소가 바뀌므로 찾은 요소를 그 자리에서 바로 쓴다
    await until('explorer row draggable', () => row()?.draggable === true)
    const dt2 = new DataTransfer()
    await until('dragstart carries path', () => {
      row()?.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer: dt2 }))
      return dt2.getData('application/x-hfc-path') === target
    })
    const over2 = new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt2 })
    wrap.dispatchEvent(over2)
    if (!over2.defaultPrevented) throw new Error('dragover from explorer not accepted')
    wrap.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt2 }))
    row()?.dispatchEvent(new DragEvent('dragend', { bubbles: true, dataTransfer: dt2 }))
    await until('explorer path typed', async () => (await rpc<{ text: string }>('session.read', { session_id: s.id })).text.includes(`${shellEscapePath(target)} `))
    if ((await rpc<{ text: string }>('session.read', { session_id: s.id })).text.includes('should-not-be-used')) throw new Error('used pasteboard instead of explorer path')
    await rpc('session.close', { session_id: s.id })
    dockApi()?.getPanel(panelId(s.id))?.api.close()
  })

  await step('a real (native) Finder drop on an agent terminal types the paths', async () => {
    const { openSessionPanel, panelId, whenLayoutLoaded } = await import('./dock')
    const { shellEscapePath } = await import('./components/TerminalView')
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    await whenLayoutLoaded(wsId)
    // 에이전트처럼: 브래킷 붙여넣기를 켠 TUI
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, kind: 'agent', argv: ['/bin/sh', '-c', "printf '\\033[?2004h'; cat"] })
    await useStore.getState().refresh()
    openSessionPanel(s)
    await until('agent terminal', () => !!dockApi()?.getPanel(panelId(s.id))?.view.content.element.querySelector('.xterm-screen'))
    await sleep(500)
    const r = (dockApi()!.getPanel(panelId(s.id))!.view.content.element.querySelector('.xterm-screen') as HTMLElement).getBoundingClientRect()
    const file = `${wsPath}/드롭 네이티브.txt`
    // WKWebView에 draggingEntered → draggingUpdated → performDragOperation을 실제로 보낸다 (JS 이벤트 흉내가 아님)
    const phases = await invoke<number[]>('selftest_native_drop', { paths: [file], x: r.left + r.width / 2, y: r.top + r.height / 2 })
    const screen = async () => (await rpc<{ text: string }>('session.read', { session_id: s.id })).text.replace(/\n/g, '')
    try {
      await until('native drop typed', async () => (await screen()).includes(shellEscapePath(file)), 4000)
    } catch {
      throw new Error(`native drop not typed: phases=${JSON.stringify(phases)} screen=${JSON.stringify((await screen()).slice(-200))}`)
    }
    await rpc('session.close', { session_id: s.id })
    dockApi()?.getPanel(panelId(s.id))?.api.close()
  })

  await step('cmd+v in a terminal pastes images as a saved PNG path, copied files as paths, text as text', async () => {
    const { openSessionPanel, panelId, whenLayoutLoaded } = await import('./dock')
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    await whenLayoutLoaded(wsId)
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/cat'] })
    await useStore.getState().refresh()
    openSessionPanel(s)
    await until('terminal', () => !!dockApi()?.getPanel(panelId(s.id))?.view.content.element.querySelector('.xterm-helper-textarea'))
    await sleep(400)
    const ta = dockApi()!.getPanel(panelId(s.id))!.view.content.element.querySelector('.xterm-helper-textarea') as HTMLTextAreaElement
    // 긴 경로는 터미널 폭에서 줄이 바뀌므로 줄바꿈을 빼고 본다
    const screen = async () => (await rpc<{ text: string }>('session.read', { session_id: s.id })).text.replace(/\n/g, '')
    const cmdV = () => {
      ta.focus()
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'v', code: 'KeyV', metaKey: true, bubbles: true, cancelable: true }))
    }
    // 1) 이미지 (1×1 PNG) → 임시 폴더의 PNG 경로
    const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg=='
    await invoke('selftest_set_clipboard', { pngBase64: png, files: [], text: null })
    cmdV()
    await until('image path pasted', async () => /hfc-paste\/image-[0-9-]+\.png /.test(await screen()))
    const imgPath = (await screen()).match(/(\S*hfc-paste\/image-[0-9-]+\.png)/)![1]
    const dir = imgPath.slice(0, imgPath.lastIndexOf('/'))
    const listed = await rpc<{ name: string }[] | { entries: { name: string }[] }>('fs.list', { path: dir })
    const names = (Array.isArray(listed) ? listed : listed.entries).map((x) => x.name)
    if (!names.includes(imgPath.slice(dir.length + 1))) throw new Error(`saved image missing in ${dir}: ${names}`)
    // 2) Finder에서 복사한 파일 → 이스케이프한 경로
    const f = `${wsPath}/복사 (1).txt`
    await invoke('selftest_set_clipboard', { pngBase64: null, files: [f], text: null })
    cmdV()
    const { shellEscapePath } = await import('./components/TerminalView')
    await until('file path pasted', async () => (await screen()).includes(shellEscapePath(f) + ' '))
    // 3) 글 → 그대로 (한 번만)
    await invoke('selftest_set_clipboard', { pngBase64: null, files: [], text: 'paste-한글-ok' })
    cmdV()
    await until('text pasted', async () => (await screen()).includes('paste-한글-ok'))
    await sleep(300)
    if ((await screen()).split('paste-한글-ok').length !== 2) throw new Error('text pasted twice')
    await rpc('session.close', { session_id: s.id })
    dockApi()?.getPanel(panelId(s.id))?.api.close()
  })

  // 모델이 없으면 받기까지(1%만 받고 취소), HFC_HOME/models에 모델을 두고 HFC_VOICE_WAV=<"테스트 돌려 줘"를 말한 wav>로 돌리면 전송까지 본다
  const voiceReady = await invoke<boolean>('voice_ready')
  const overlay = () => document.querySelector<HTMLElement>('.voice')
  const overlayButton = (label: string) => {
    const b = [...(overlay()?.querySelectorAll('button') ?? [])].find((x) => x.textContent?.startsWith(label))
    if (!b) throw new Error(`no "${label}" button: ${overlay()?.textContent}`)
    return b
  }
  const micOf = (sessionId: number) => {
    const b = dockApi()!.getPanel(`s:${sessionId}`)!.view.content.element.querySelector<HTMLElement>('.voice-button')
    if (!b) throw new Error('no mic button on the terminal')
    const r = b.getBoundingClientRect()
    if (!b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))) throw new Error('mic button is covered')
    return b
  }
  const press = (sessionId: number) => micOf(sessionId).dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true }))
  const release = () => document.body.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))
  if (!voiceReady) {
    await step('voice: first use offers the model, downloads with progress, can be cancelled', async () => {
      const sid = dockApi()!.panels.map((p) => (p.params as any)?.sessionId as number | undefined).find((x) => x != null)!
      dockApi()!.getPanel(`s:${sid}`)!.api.setActive()
      await sleep(300)
      press(sid)
      release()
      await until('offer', () => !!overlay()?.textContent?.includes('1.4GB'))
      overlayButton('취소').click()
      await until('offer closed', () => !overlay())
      press(sid)
      release()
      await until('offer again', () => !!overlay()?.textContent?.includes('1.4GB'))
      overlayButton('받기').click()
      await until('progress', () => /받는 중 [1-9]/.test(overlay()?.textContent ?? ''), 60000)
      log(`voice download: ${overlay()?.textContent}`)
      overlayButton('취소').click()
      await until('download stopped', () => !overlay())
    })
  } else await step('voice: holding the mic records, releasing types the transcript into that session and submits it, Esc and a tap cancel', async () => {
    const { openSessionPanel, panelId, whenLayoutLoaded } = await import('./dock')
    const { useVoice } = await import('./voice')
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    await whenLayoutLoaded(wsId)
    const open = async () => {
      const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/cat'] })
      await useStore.getState().refresh()
      openSessionPanel(s)
      const find = () => dockApi()?.getPanel(panelId(s.id))?.view.content.element.querySelector<HTMLTextAreaElement>('.xterm-helper-textarea')
      await until('terminal', () => !!find())
      await sleep(400)
      return { id: s.id, ta: find()! }
    }
    const screen = async (id: number) => (await rpc<{ text: string }>('session.read', { session_id: id })).text
    const key = (ta: HTMLElement, init: KeyboardEventInit) => ta.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }))
    const a = await open()
    a.ta.blur()
    press(a.id)
    await until('recording', () => useVoice.getState().phase === 'recording')
    if (!overlay()?.querySelector('.codicon-mic')) throw new Error('no recording indicator')
    if (!micOf(a.id).classList.contains('voice-on')) throw new Error('mic button does not show recording')
    if (document.activeElement !== a.ta) throw new Error('terminal not focused')
    // 누른 채 다른 탭으로 옮겨도 시작한 세션에 들어간다
    const b = await open()
    await sleep(400)
    if (useVoice.getState().phase !== 'recording') throw new Error('stopped while still holding')
    release()
    // cat은 Enter를 받아야 줄을 되풀이한다 → 같은 줄이 두 번 보이면 Enter까지 간 것
    const lines = async () => (await screen(a.id)).trim().split('\n').map((l) => l.trim())
    await until('transcript submitted', async () => (await lines()).filter((l) => l.includes('테스트')).length === 2, 20000)
    await until('idle', () => useVoice.getState().phase === 'idle')
    const typed = await lines()
    log(`voice transcript: ${typed[0]}`)
    if (typed.length !== 2 || typed[0] !== typed[1]) throw new Error(`not submitted once: ${JSON.stringify(typed)}`)
    if ((await screen(b.id)).trim()) throw new Error('typed into the wrong session')
    // Esc: 취소하고, 터미널로는 보내지 않는다
    press(b.id)
    await until('recording again', () => useVoice.getState().phase === 'recording')
    key(b.ta, { key: 'Escape', code: 'Escape' })
    if (useVoice.getState().phase !== 'idle') throw new Error('Esc did not cancel')
    release()
    // 짧게 누르기만 하면 입력하지 않고 쓰는 법을 알려 준다
    press(b.id)
    release()
    await until('tap hint', () => !!document.querySelector('.toast')?.textContent?.includes('누르고 있는 동안'))
    micOf(b.id) // 알림이 마이크 버튼을 가리지 않는다
    await until('idle after tap', () => useVoice.getState().phase === 'idle')
    await sleep(800)
    if ((await screen(b.id)).trim()) throw new Error(`Esc or transcript reached the terminal: ${await screen(b.id)}`)
    for (const s of [a, b]) {
      await rpc('session.close', { session_id: s.id })
      dockApi()?.getPanel(panelId(s.id))?.api.close()
    }
  })

  await step('active processes: commands an agent runs and their ports, under the workspaces, with a stop button', async () => {
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    // 가짜 에이전트 'claude' 스크립트가 셸 -c로 서버를 띄운다 (claude의 Bash 도구처럼)
    const port = 20000 + Math.floor(Math.random() * 20000)
    const dir = `${wsPath}/.st-agent`
    await rpc('fs.create', { path: dir, is_dir: true }).catch(() => {})
    await rpc('fs.write', { path: `${dir}/claude`, content: `#!/bin/sh\n/bin/sh -c 'python3 -m http.server ${port} --bind 127.0.0.1; true' &\nsleep 60\n` })
    const s = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/sh', `${dir}/claude`] })
    await useStore.getState().refresh()
    useStore.setState({ activeView: 'workspaces', sidebarVisible: true })
    const row = () => document.querySelector<HTMLElement>('.procs-box .proc-row')
    try {
      await until('process row with port', () => !!row()?.querySelector('.proc-port')?.textContent?.includes(`:${port}`), 15000)
      const r = row()!
      if (r.querySelector('.tree-label')?.textContent !== `python3 -m http.server ${port} --bind 127.0.0.1; true`) throw new Error('label: ' + r.textContent)
      if (!r.querySelector('.tree-dim')?.textContent?.includes(s.name)) throw new Error('owner: ' + r.textContent)
      // 종료 버튼: 그 명령과 서버만 끝나고 에이전트 세션은 남는다
      const stop = r.querySelector<HTMLButtonElement>('.tree-actions button')
      if (!stop?.title.startsWith('종료')) throw new Error('no stop button: ' + r.innerHTML)
      stop.click()
      await until('row gone after stop', () => !row(), 10000)
      await until('task gone in the daemon', async () => (await rpc<unknown[]>('agent.tasks')).length === 0, 10000)
      if ((await rpc<SessionInfo[]>('session.list')).find((x) => x.id === s.id)?.exit_code != null) throw new Error('stop ended the agent session too')
    } finally {
      await rpc('session.close', { session_id: s.id })
    }
  })

  await step('tab context menu: close others/right/all, split left-right and top-bottom', async () => {
    const { openSessionPanel, panelId, whenLayoutLoaded } = await import('./dock')
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    await whenLayoutLoaded(wsId)
    dockApi()!.clear()
    const spawn = async (groupId?: string) => {
      const x = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv: ['/bin/zsh', '-f', '-i'] })
      await useStore.getState().refresh()
      openSessionPanel(x, undefined, groupId)
      await until('tab open', () => !!dockApi()?.getPanel(panelId(x.id)))
      return x
    }
    const pnl = (id: number) => dockApi()!.getPanel(panelId(id))!
    const menu = async (id: number) => {
      const tab = pnl(id).view.tab.element.querySelector('.session-tab') as HTMLElement
      await until('tab rendered', () => !!pnl(id).view.tab.element.querySelector('.session-tab'))
      ;(pnl(id).view.tab.element.querySelector('.session-tab') ?? tab).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 200, clientY: 100 }))
      await until('menu open', () => !!document.querySelector('.ctx-menu'))
      return [...document.querySelectorAll<HTMLButtonElement>('.ctx-menu .ctx-item')]
    }
    const pick = async (id: number, label: string) => {
      const it = (await menu(id)).find((b) => b.firstElementChild?.textContent === label)
      if (!it) throw new Error(`no menu item ${label}: ${[...document.querySelectorAll('.ctx-menu .ctx-item')].map((b) => b.textContent)}`)
      if (it.disabled) throw new Error(`${label} disabled`)
      it.click()
      await until('menu closed', () => !document.querySelector('.ctx-menu'))
    }
    const rect = (id: number) => pnl(id).group.element.getBoundingClientRect()
    const listed = (id: number) => useStore.getState().sessions.some((x) => x.id === id)

    const a = await spawn()
    const g = pnl(a.id).group.id
    const b = await spawn(g)
    const c = await spawn(g)
    await sleep(400)
    const labels = (await menu(b.id)).map((x) => x.firstElementChild?.textContent)
    for (const l of ['닫기', '기타 항목 닫기', '오른쪽에 있는 항목 닫기', '모두 닫기', '좌우로 나누기', '상하로 나누기']) if (!labels.includes(l)) throw new Error(`missing ${l}: ${labels}`)
    document.querySelector<HTMLElement>('.ctx-backdrop')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    await until('closed', () => !document.querySelector('.ctx-menu'))

    // 좌우: b가 오른쪽 새 그룹으로
    await pick(b.id, '좌우로 나누기')
    await until('b right of a', () => pnl(b.id).group.id !== g && rect(b.id).left >= rect(a.id).right - 2)
    // 상하: c가 아래 새 그룹으로
    await pick(c.id, '상하로 나누기')
    await until('c below a', () => pnl(c.id).group.id !== g && rect(c.id).top >= rect(a.id).bottom - 2)
    // 혼자인 탭: 기타 닫기 비활성, 나누기는 새 터미널
    const items = await menu(a.id)
    if (!items.find((x) => x.textContent === '기타 항목 닫기')?.disabled) throw new Error('close others should be disabled when alone')
    if (!items.some((x) => x.textContent === '좌우로 나누기 (오른쪽에 새 터미널)')) throw new Error('alone split label')
    document.querySelector<HTMLElement>('.ctx-backdrop')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))

    // 오른쪽 닫기 / 기타 닫기 / 모두 닫기 (쉬는 셸은 세션도 끝남)
    const d = await spawn(g)
    const e = await spawn(g)
    await sleep(400)
    pnl(a.id).api.setActive()
    await pick(a.id, '오른쪽에 있는 항목 닫기')
    await until('right of a closed', () => !dockApi()?.getPanel(panelId(d.id)) && !dockApi()?.getPanel(panelId(e.id)) && !!dockApi()?.getPanel(panelId(a.id)))
    await until('their sessions ended', () => !listed(d.id) && !listed(e.id))
    const f = await spawn(g)
    await sleep(400)
    await pick(f.id, '기타 항목 닫기')
    await until('a closed, f kept', () => !dockApi()?.getPanel(panelId(a.id)) && !!dockApi()?.getPanel(panelId(f.id)))
    for (const x of [b, c, f]) await pick(x.id, '모두 닫기')
    await until('all closed', () => ![a, b, c, f].some((x) => dockApi()?.getPanel(panelId(x.id)) || listed(x.id)))
  })

  await step('closing a terminal tab ends the session and removes it from the sidebar (asks when busy)', async () => {
    const { openSessionPanel, panelId } = await import('./dock')
    const { closeActivePanel } = await import('./commands')
    const wsId = useStore.getState().workspaces.find((w) => w.path === wsPath)!.id
    useStore.getState().setActiveWorkspace(wsId)
    const { whenLayoutLoaded } = await import('./dock')
    await whenLayoutLoaded(wsId)
    useStore.setState({ sidebarVisible: true })
    useStore.getState().setView('workspaces')
    const spawn = async (argv: string[]) => {
      const x = await rpc<SessionInfo>('session.spawn', { workspace_id: wsId, argv })
      await useStore.getState().refresh()
      openSessionPanel(x)
      await until('tab open', () => !!dockApi()?.getPanel(panelId(x.id)))
      return x
    }
    const tabClose = (id: number) => {
      const tab = [...document.querySelectorAll('.dv-tab')].find((t) => t.contains(dockApi()!.getPanel(panelId(id))!.view.tab.element)) as HTMLElement
      ;(tab.querySelector('.session-tab-close') as HTMLElement).click()
    }
    const listed = (id: number) => useStore.getState().sessions.some((x) => x.id === id)

    // 1) 프롬프트에서 쉬는 셸: 묻지 않고 종료 + 목록에서 사라짐
    const idle = await spawn(['/bin/zsh', '-f', '-i'])
    await sleep(500)
    tabClose(idle.id)
    await until('idle shell removed', () => !listed(idle.id) && !dockApi()?.getPanel(panelId(idle.id)))

    // 2) 프로그램이 도는 셸: 묻는다 → '탭만 닫기'는 세션 유지 → ⌘W 경로로 다시 열어 '종료'
    const busy = await spawn(['/bin/zsh', '-f', '-i'])
    await sleep(500)
    await rpc('session.send_text', { session_id: busy.id, text: 'sleep 30', submit: true })
    await until('busy', async () => (await rpc<{ busy: boolean }>('session.busy', { session_id: busy.id })).busy)
    tabClose(busy.id)
    await until('asks', () => !!useStore.getState().quick?.placeholder?.includes('sleep 30'))
    let q = useStore.getState().quick!
    useStore.getState().openQuick(null)
    q.onAccept({ id: 'detach', label: '' } as any, '')
    await until('tab closed, session kept', () => !dockApi()?.getPanel(panelId(busy.id)))
    if (!listed(busy.id)) throw new Error('detach removed the session')
    openSessionPanel(useStore.getState().sessions.find((x) => x.id === busy.id)!)
    await until('reopened', () => dockApi()?.activePanel?.id === panelId(busy.id))
    closeActivePanel()
    await until('asks again', () => !!useStore.getState().quick?.placeholder?.includes('sleep 30'))
    q = useStore.getState().quick!
    useStore.getState().openQuick(null)
    q.onAccept({ id: 'kill', label: '' } as any, '')
    await until('busy shell removed', () => !listed(busy.id) && !dockApi()?.getPanel(panelId(busy.id)))

    // 3) 이미 끝난 세션: 묻지 않고 목록에서 지움
    const done = await spawn(['/bin/sh', '-c', 'exit 0'])
    await until('exited', async () => {
      await useStore.getState().refresh()
      return useStore.getState().sessions.find((x) => x.id === done.id)?.exit_code != null
    })
    tabClose(done.id)
    await until('exited session removed', () => !listed(done.id))
  })

  await step('dragging a tab shows snap layouts; dropping on a zone arranges all tabs in that grid', async () => {
    const { dockApi } = await import('./dock')
    const api = dockApi()!
    // 앞 단계에서 열린 탭이 많으면 넘친 탭이 목록에 숨으므로 비우고 시작한다
    api.clear()
    for (const f of ['README.md', 'src/main.rs', 'tool.go']) await openFile(`${wsPath}/${f}`)
    await until('3 tabs', () => api.panels.length === 3)
    const readme = `${wsPath}/README.md`
    const panel = api.panels.find((p) => (p.params as any)?.path === readme)!
    const gridGroups = () => api.groups.filter((g) => g.api.location.type === 'grid')
    const tabs = api.panels.length

    // 탭 끌기 시작 → 위쪽 손잡이 → 그 위로 끌고 오면 레이아웃 펼침
    const findTab = () => [...document.querySelectorAll('.dv-tab')].find((t) => t.textContent?.includes('README.md')) as HTMLElement | undefined
    await until('README tab rendered', () => !!findTab())
    const tab = findTab()!
    const dt = new DataTransfer()
    tab.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer: dt }))
    await until('snap handle', () => !!document.querySelector('.snap-bar .snap-handle'))
    const bar = document.querySelector('.snap-bar') as HTMLElement
    bar.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: dt }))
    await until('layouts shown', () => document.querySelectorAll('.snap-layout').length === 6)
    const zone = document.querySelector('[data-snap="quad:3"]') as HTMLElement
    zone.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: dt }))
    bar.dispatchEvent(new DragEvent('dragleave', { bubbles: true, cancelable: true, dataTransfer: dt }))
    zone.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }))
    await until('zone highlighted', () => !!document.querySelector('[data-snap="quad:3"].hot'))
    zone.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }))
    tab.dispatchEvent(new DragEvent('dragend', { bubbles: true, dataTransfer: dt }))
    await until('bar hidden', () => !document.querySelector('.snap-bar'))

    // 2×2: README는 오른쪽 아래, 탭은 하나도 없어지지 않는다
    await until('4 groups', () => gridGroups().length === 4)
    if (api.panels.length !== tabs) throw new Error(`tabs ${tabs} → ${api.panels.length}`)
    const box = (g: any) => g.element.getBoundingClientRect() as DOMRect
    const rg = api.getPanel(panel.id)!.group
    const others = gridGroups().filter((g) => g !== rg)
    if (!others.every((g) => box(g).left < box(rg).left + 1 && box(g).top < box(rg).top + 1)) throw new Error('README not in bottom-right')
    if (api.activePanel?.id !== panel.id) throw new Error('dragged tab not active')

    // 3열: 너비가 고르게
    const { applySnapLayout } = await import('./components/SnapLayouts')
    applySnapLayout('thirds', 0, panel.id)
    await until('3 groups', () => gridGroups().length === 3)
    const widths = gridGroups().map((g) => box(g).width)
    if (Math.max(...widths) - Math.min(...widths) > 4) throw new Error('uneven columns ' + widths.join(','))
    if (api.panels.length !== tabs) throw new Error('tabs lost on thirds')
  })

  const remote = await invoke<string | null>('selftest_remote')
  // React가 아는 방식으로 입력칸 값을 바꾼다
  const typeInto = (sel: string, v: string) => {
    const inp = document.querySelector(sel) as HTMLInputElement
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(inp, v)
    inp.dispatchEvent(new Event('input', { bubbles: true }))
  }
  const click = (sel: string) => (document.querySelector(sel) as HTMLElement).click()
  const text = (sel: string) => document.querySelector(sel)?.textContent ?? ''
  if (remote && (!only || 'remote access dialog'.includes(only))) {
    // 이 컴퓨터 열어 주기: 하네스가 config.toml에 lan_bind=127.0.0.1을 넣어 방화벽 창 없이 루프백에만 연다
    await step('remote access dialog: allow LAN, make a code, see the device, revoke', async () => {
      const { useHosts, setServe } = await import('./hosts')
      const { hostRemove } = await import('./ipc')
      await until('computers section', () => !!document.querySelector('.computers .computers-serve'))
      click('.computers .computers-serve')
      await until('serve tab', () => !!document.querySelector('.remote-dialog .rd-tab.active[data-tab="serve"]') && text('.rd-status') !== '확인하는 중…')
      if ((document.querySelector('.rd-enable') as HTMLInputElement).checked) throw new Error('serve should start off')
      click('.rd-net-lan')
      await until('lan chosen', () => (document.querySelector('.rd-net-lan') as HTMLInputElement).checked)
      if ((document.querySelector('.rd-enable') as HTMLInputElement).checked) throw new Error('choosing network turned serve on')
      click('.rd-pair')
      await until('code shown', () => /^[A-Z0-9]{4}(-[A-Z0-9]{4}){5}$/.test(text('.rd-pair-code')))
      if (!(document.querySelector('.rd-enable') as HTMLInputElement).checked) throw new Error('making a code did not turn serve on')
      if (!text('.rd-status').includes('열려 있음')) throw new Error('status ' + text('.rd-status'))
      if (!text('.rd-left').includes('남음')) throw new Error('countdown ' + text('.rd-left'))
      const addr = text('.rd-pair-addr')
      const code = text('.rd-pair-code')
      // 다른 컴퓨터 추가 탭: "주소 코드"를 한 번에 붙여 넣으면 두 칸으로 나뉜다 (여기서는 이 앱이 스스로를 등록한다)
      click('.rd-tab[data-tab="add"]')
      await until('add tab', () => !!document.querySelector('.rd-addr'))
      const dt = new DataTransfer()
      dt.setData('text/plain', `${addr} ${code}`)
      document.querySelector('.rd-addr')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }))
      await until('split paste', () => (document.querySelector('.rd-addr') as HTMLInputElement).value === addr && (document.querySelector('.rd-code-input') as HTMLInputElement).value === code)
      const before = useHosts.getState().hosts.length
      click('.rd-submit')
      await until('dialog closed after add', () => !document.querySelector('.remote-dialog'), 8000)
      await until('host added', () => useHosts.getState().hosts.length === before + 1)
      const self = useHosts.getState().hosts[before]
      // 등록된 기기에 보이고 접속 중
      click('.computers .computers-serve')
      await until('device listed and connected', () => [...document.querySelectorAll('.rd-device')].some((d) => d.querySelector('.rd-dev-seen.on')), 8000)
      if (document.querySelector('.rd-pairbox')) throw new Error('old code box should not persist across opens')
      // 해제하면 그 연결이 거부로 바뀐다
      window.confirm = () => true
      click('.rd-device .rd-revoke')
      await until('device gone', () => !document.querySelector('.rd-device'), 5000)
      await until('host refused after revoke', () => useHosts.getState().hosts.find((h) => h.key === self.key)?.state === 'error', 8000)
      // 잘못 넣은 주소는 창 안에 이유가 보인다
      click('.rd-tab[data-tab="add"]')
      await until('add tab again', () => !!document.querySelector('.rd-addr'))
      typeInto('.rd-addr', '127.0.0.1:1')
      typeInto('.rd-code-input', code)
      click('.rd-submit')
      await until('inline error', () => !!document.querySelector('.remote-dialog .rd-error'), 8000)
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
      await until('esc closes', () => !document.querySelector('.remote-dialog'))
      await hostRemove(self.key)
      await useHosts.getState().refresh()
      await setServe(false, false)
    })
  }
  if (remote && (!only || 'remote computer'.includes(only))) {
    let switching = false
    await step('remote computer: add with code, list in sidebar and title bar', async () => {
      const [addr, code, path] = remote.split('::')
      await until('computers section', () => !!document.querySelector('.computers .host-row.selected'))
      if (!document.querySelector('.computers .host-row.selected')?.textContent?.includes('이 컴퓨터')) throw new Error('this computer not first/selected')
      // + → 다른 컴퓨터 추가 탭에 주소와 코드를 넣는다
      click('.computers .computers-add')
      await until('add dialog', () => !!document.querySelector('.remote-dialog .rd-addr'))
      typeInto('.rd-addr', addr)
      typeInto('.rd-code-input', code)
      click('.rd-submit')
      await until('dialog closed', () => !document.querySelector('.remote-dialog'), 8000)
      const { useHosts } = await import('./hosts')
      const h = useHosts.getState().hosts.find((x) => x.addr === addr)
      if (!h) throw new Error('add failed: ' + useStore.getState().toast)
      await until('remote row connected', () => !!document.querySelector(`.computers .host-row[data-host="${h.key}"] .host-dot.connected`))
      if (!document.querySelector(`.computers .host-row[data-host="${h.key}"]`)?.textContent?.includes(h.name)) throw new Error('row name')
      // 타이틀 바: 왼쪽 PC 목록, PC에 마우스를 올리면 오른쪽에 그 PC의 워크스페이스
      ;(document.querySelector('.titlebar-ws') as HTMLElement).click()
      await until('switcher', () => document.querySelectorAll('.host-switcher .hs-hosts .hs-row').length >= 3)
      // 테스트의 두 데몬은 같은 Mac이라 이름이 같다 → key로 찾는다
      const row = document.querySelector(`.hs-hosts .hs-row[data-host="${h.key}"]`) as HTMLElement
      row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
      const name = path.split('/').pop()!
      await until('remote workspaces listed', () => [...document.querySelectorAll('.hs-workspaces .hs-ws')].some((w) => (w as HTMLElement).title === path), 8000)
      if (!document.querySelector('.hs-workspaces .hs-title')?.textContent?.includes(h.name)) throw new Error('column title')
      const ws = [...document.querySelectorAll('.hs-workspaces .hs-ws')].find((w) => (w as HTMLElement).title === path) as HTMLElement
      if (!ws.textContent?.includes(name)) throw new Error('ws label')
      sessionStorage.setItem(PHASE, JSON.stringify({ step: 'remote', failed, key: h.key, name: h.name, path }))
      switching = true
      // 앞 단계가 남긴 저장 안 한 파일 때문에 확인 창이 떠 멈추지 않게
      window.confirm = () => true
      ws.click()
    })
    // 창을 다시 불러오는 중이면 여기서 멈추고 다음 단계는 새 페이지가 이어 간다
    if (switching && !failed) return
    sessionStorage.removeItem(PHASE)
  }

  log(`DONE failed=${failed}`)
  await sleep(300)
  await invoke('selftest_exit', { code: failed ? 1 : 0 })
}

const PHASE = 'hfc-selftest-phase'

/** PC를 바꾼 뒤 이어지는 단계: 원격 워크스페이스·터미널·막힌 동작·재연결 → 이 컴퓨터로 돌아오기 */
async function runRemotePhase(raw: string) {
  const st = JSON.parse(raw) as { step: string; failed: number; key: string; name: string; path: string }
  let failed = st.failed
  const step = async (name: string, f: () => Promise<void>) => {
    try {
      await f()
      log(`PASS ${name}`)
    } catch (e) {
      failed++
      log(`FAIL ${name}: ${e}`)
    }
  }
  await sleep(1500)
  if (st.step === 'remote') {
    await step('remote computer: window shows that computer and its workspace', async () => {
      if (HOST !== st.key) throw new Error(`host ${HOST}`)
      await until('remote workspace active', () => useStore.getState().workspaces.find((w) => w.id === useStore.getState().activeWorkspaceId)?.path === st.path, 8000)
      await until('title shows computer', () => !!document.querySelector('.titlebar-ws')?.textContent?.includes(st.name))
      if (!document.querySelector(`.computers .host-row.selected[data-host="${st.key}"]`)) throw new Error('selected row')
    })
    await step('remote computer: terminal over TLS echoes on screen', async () => {
      await until('dock has terminal', () => !!dockApi()?.panels.some((x) => (x.params as any)?.sessionId != null), 8000)
      const p = dockApi()!.panels.find((x) => (x.params as any)?.sessionId != null)!
      const sid = (p.params as any).sessionId as number
      // 화면과 같은 길(백엔드 → 그 컴퓨터의 TLS 연결 → PTY 채널)로 출력을 받는다 (WebGL 터미널은 글이 DOM에 없다)
      const { ptyAttach, ptyDetach } = await import('./ipc')
      let out = ''
      const dec = new TextDecoder()
      const sub = await ptyAttach(sid, 100, 30, (d) => (out += dec.decode(d, { stream: true })))
      await rpc('session.send_text', { session_id: sid, text: 'echo remote-$((40+2))', submit: true })
      try {
        await until('echo over pty channel', () => out.includes('remote-42'), 8000)
      } finally {
        await ptyDetach(sid, sub)
      }
    })
    await step('remote computer: local-only actions are blocked', async () => {
      if (!(await isRemote())) throw new Error('isRemote false')
      const { openFolder } = await import('./commands')
      void openFolder()
      await until('path prompt', () => !!useStore.getState().quick?.placeholder.includes('전체 경로'))
      useStore.getState().openQuick(null)
    })
    await step('remote computer: reconnects after its daemon restarts', async () => {
      // 상태 변화는 순식간이라(1초 안에 다시 붙기도 한다) 화면 대신 hfc-host 알림을 모아 본다
      const { onHostChange } = await import('./ipc')
      const seen: string[] = []
      let banner = false
      const un = await onHostChange((h) => h.key === st.key && seen.push(h.state))
      const obs = new MutationObserver(() => (banner ||= !!document.querySelector('.host-banner')))
      obs.observe(document.body, { childList: true, subtree: true })
      try {
        await rpc('daemon.shutdown').catch(() => {})
        // 자가 테스트 스크립트가 그 데몬을 다시 띄운다 → 1·2·5초 간격으로 다시 붙는다
        await until('reconnecting then connected', () => seen.includes('reconnecting') && seen[seen.length - 1] === 'connected', 40000)
      } finally {
        un()
        obs.disconnect()
      }
      if (!banner) throw new Error('no disconnected banner; states=' + seen.join(','))
      await until('banner gone', () => !document.querySelector('.host-banner'))
      await until('workspaces back', () => useStore.getState().workspaces.some((w) => w.path === st.path), 8000)
      await until('dot connected', () => !!document.querySelector('.computers .host-row.selected .host-dot.connected'))
    })
    sessionStorage.setItem(PHASE, JSON.stringify({ ...st, step: 'back', failed }))
    const { switchHost } = await import('./hosts')
    await switchHost('local')
    return
  }
  await step('remote computer: back on this computer', async () => {
    if (HOST !== 'local') throw new Error(`host ${HOST}`)
    await until('local selected', () => !!document.querySelector('.computers .host-row.selected')?.textContent?.includes('이 컴퓨터'))
    await until('remote still listed', () => !!document.querySelector(`.computers .host-row[data-host="${st.key}"]`))
    if (useStore.getState().workspaces.some((w) => w.path === st.path)) throw new Error('remote workspace leaked into local list')
  })
  sessionStorage.removeItem(PHASE)
  log(`DONE failed=${failed}`)
  await sleep(300)
  await invoke('selftest_exit', { code: failed ? 1 : 0 })
}
