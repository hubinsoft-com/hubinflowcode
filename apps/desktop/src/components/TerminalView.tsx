// xterm.js 터미널: 데몬 세션에 attach해 출력·입력·크기 변경을 중계한다
import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { Unicode11Addon } from '@xterm/addon-unicode11'
import { WebglAddon } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'
import { HOST, onDaemonEvent, ptyAttach, ptyDetach, ptyInput, ptyInputBinary, rpc } from '../ipc'
import { useStore } from '../store'
import { isGlobalKey } from '../commands'
import { useTheme } from '../theme'
import { fontSize, useFontSize } from '../zoom'
import { bridgeInlineHangul } from '../inlineHangul'
import { VoiceButton } from '../voice'
import { isMac } from '../platform'


/** 셸에 그대로 넣을 수 있게 경로를 역슬래시로 이스케이프한다 (macOS 터미널.app과 같은 방식, 한글 등 비 ASCII는 그대로) */
export function shellEscapePath(p: string) {
  // Windows(PowerShell): 역슬래시는 경로 구분자라 이스케이프에 못 쓴다 → 필요할 때만 큰따옴표로 감싼다
  if (!isMac && /^[A-Za-z]:[\\/]|^\\\\/.test(p)) return /[\s'&(){};,`$]/.test(p) ? `"${p.replace(/[`$"]/g, '`$&')}"` : p
  return p.replace(/[^A-Za-z0-9_\-.,:/@%+=^\u0080-\uffff]/g, (c) => `\\${c}`)
}

/** 탐색기 항목을 끌 때 dataTransfer에 담는 전체 경로 형식 */
export const HFC_PATH_MIME = 'application/x-hfc-path'

/** 끌어다 놓은 파일 경로들을 터미널 입력으로 넣는다 (붙여넣기처럼 — 실행하지는 않음, 끝에 공백).
 *  탐색기에서 끈 것은 dataTransfer의 경로, Finder에서 끈 것은 macOS 드래그 페이스트보드에서 읽는다 */
async function dropFiles(term: Terminal | null, dt: DataTransfer) {
  const own = dt.getData(HFC_PATH_MIME)
  // 다른 컴퓨터의 터미널에는 이 컴퓨터(Finder)의 경로가 맞지 않는다 — 앱 탐색기에서 끈 그 컴퓨터의 경로만 넣는다
  if (!own && HOST !== 'local') return useStore.getState().showToast('다른 컴퓨터의 터미널에는 이 컴퓨터의 파일을 넣을 수 없습니다 (앱 탐색기에서 끄는 파일은 됩니다)')
  const paths = own ? [own] : await invoke<string[]>('dragged_files').catch(() => [] as string[])
  trace(`dropFiles own=${JSON.stringify(own)} paths=${JSON.stringify(paths)} term=${!!term}`)
  if (!term || paths.length === 0) return
  // macOS는 한글 경로를 풀어 쓴 자모(NFD)로 준다 — 화면·에이전트에 깨져 보이지 않게 NFC로 (APFS는 정규화와 무관하게 찾는다)
  term.paste(paths.map((p) => shellEscapePath(p.normalize('NFC'))).join(' ') + ' ')
  term.focus()
}

/** 터미널 ⌘V (macOS 클립보드에서 직접): 경로가 있으면 이스케이프해 붙이고, 없으면 글을 붙인다 */
export async function pasteClipboard(term: Terminal) {
  const r = await invoke<{ paths: string[]; text: string | null }>('clipboard_paste').catch(async () => ({ paths: [] as string[], text: await navigator.clipboard.readText().catch(() => null) }))
  if (r.paths.length && HOST !== 'local') useStore.getState().showToast('다른 컴퓨터의 터미널에는 이 컴퓨터의 파일·이미지를 붙여 넣을 수 없습니다')
  else if (r.paths.length) term.paste(r.paths.map((p) => shellEscapePath(p.normalize('NFC'))).join(' ') + ' ')
  else if (r.text) term.paste(r.text)
}

// 임시 진단: 창 전체의 끌기 이벤트를 기록한다 (원인 확인 뒤 지운다)
const trace = (line: string) => void invoke('drop_trace', { line }).catch(() => {})
const desc = (t: EventTarget | null) => (t instanceof Element ? `${t.tagName.toLowerCase()}.${String(t.className).split(' ').slice(0, 2).join('.')}` : String(t))
let lastOver = 0
for (const type of ['dragenter', 'dragover', 'dragleave', 'drop', 'dragend', 'dragstart']) {
  window.addEventListener(type, (e) => {
    if (type === 'dragover') {
      if (Date.now() - lastOver < 400) return
      lastOver = Date.now()
    }
    const d = (e as DragEvent).dataTransfer
    const inTerm = e.target instanceof Element && !!e.target.closest('.terminal-wrap')
    trace(`capture ${type} target=${desc(e.target)} inTerminal=${inTerm} types=${JSON.stringify(d ? [...d.types] : null)} effect=${d?.effectAllowed}/${d?.dropEffect}`)
  }, true)
  window.addEventListener(type, (e) => {
    if (type === 'dragover' && Date.now() - lastOver > 50) return
    trace(`bubble ${type} defaultPrevented=${e.defaultPrevented}`)
  })
}

const hasFiles = (e: React.DragEvent) => e.dataTransfer.types.includes(HFC_PATH_MIME) || e.dataTransfer.types.includes('Files')

export function TerminalView({ sessionId, active }: { sessionId: number; active: boolean }) {
  const ref = useRef<HTMLDivElement>(null)
  const termRef = useRef<Terminal | null>(null)
  const fitRef = useRef<(() => void) | null>(null)
  const [exited, setExited] = useState<number | null>(null)

  useEffect(() => {
    const el = ref.current!
    const term = new Terminal({
      fontFamily: "Menlo, 'SF Mono', 'D2Coding', 'Cascadia Mono', Consolas, monospace",
      fontSize: fontSize(),
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 5000,
      allowProposedApi: true,
      macOptionIsMeta: true,
      theme: useTheme.getState().terminal,
    })
    termRef.current = term
    const fit = new FitAddon()
    term.loadAddon(fit)
    const uni = new Unicode11Addon()
    term.loadAddon(uni)
    term.unicode.activeVersion = '11'
    term.open(el)
    try {
      term.loadAddon(new WebglAddon())
    } catch {
      /* WebGL이 없으면 DOM 렌더러로 */
    }
    // 전역 단축키는 PTY로 보내지 않는다. 한글 조합 중 키는 xterm이 처리한다.
    term.attachCustomKeyEventHandler((e) => {
      if (e.type !== 'keydown') return true
      if (isGlobalKey(e)) return false
      // Windows: Ctrl+C는 선택한 글이 있으면 복사(없으면 셸로), Ctrl+Shift+C 복사, Ctrl+V·Ctrl+Shift+V 붙여넣기
      if (!isMac && e.ctrlKey && !e.altKey && !e.metaKey && !e.isComposing) {
        if (e.code === 'KeyC' && (e.shiftKey || term.hasSelection())) {
          e.preventDefault()
          void navigator.clipboard.writeText(term.getSelection())
          term.clearSelection()
          return false
        }
        if (e.code === 'KeyV') {
          e.preventDefault()
          void pasteClipboard(term)
          return false
        }
      }
      return true
    })
    // xterm은 조합 글자를 "숨은 textarea 끝에 붙는다"고 보고 끝부분을 잘라 보낸다. 그런데 textarea에는 앞서 친 글이 남아 있고
    // Cmd+←/→ 등 xterm이 처리하지 않는 키는 그 안의 커서를 옮긴다 → 한글이 중간에 들어가 끝의 옛 글자(' 등)가 대신 전송된다.
    // 커서를 항상 끝으로 되돌린다. WebKit은 입력기 글자를 keydown보다 먼저 넣으므로 다음 keydown에서는 늦다
    // → 커서를 옮긴 그 키의 기본 동작이 끝난 직후(setTimeout)에 되돌린다.
    const caretToEnd = () => {
      const ta = term.textarea
      if (!ta) return
      const n = ta.value.length
      if (ta.selectionStart !== n || ta.selectionEnd !== n) ta.setSelectionRange(n, n)
    }
    const keepCaretAtEnd = (e: KeyboardEvent) => {
      if (e.isComposing || e.target !== term.textarea) return
      caretToEnd()
      if (e.keyCode !== 229) setTimeout(caretToEnd, 0)
    }
    el.addEventListener('keydown', keepCaretAtEnd, true)
    const unbridgeHangul = bridgeInlineHangul(term, el)
    // ⌘V: 클립보드를 직접 읽는다 — 이미지는 임시 PNG 경로로, Finder에서 복사한 파일은 그 경로로, 글은 그대로.
    // (WebKit의 paste 이벤트는 이미지만 있을 때 오지 않거나 파일 이름만 준다)
    const onPasteKey = (e: KeyboardEvent) => {
      if (e.type !== 'keydown' || e.isComposing || e.key.toLowerCase() !== 'v' || !e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return
      e.preventDefault()
      e.stopPropagation()
      void pasteClipboard(term)
    }
    // 위에서 막았는데도 웹뷰가 paste를 보내면 두 번 들어가지 않게 버린다
    const dropNativePaste = (e: ClipboardEvent) => {
      e.preventDefault()
      e.stopImmediatePropagation()
    }
    el.addEventListener('keydown', onPasteKey, true)
    el.addEventListener('paste', dropNativePaste, true)

    let subId: number | null = null
    let disposed = false
    const doFit = () => {
      if (el.clientWidth === 0 || el.clientHeight === 0) return
      try {
        fit.fit()
      } catch {
        /* 숨은 상태 */
      }
    }
    doFit()
    fitRef.current = doFit
    ptyAttach(sessionId, term.cols, term.rows, (d) => term.write(d))
      .then((id) => {
        if (disposed) void ptyDetach(sessionId, id)
        else subId = id
      })
      .catch(() => setExited(-1))
    const d1 = term.onData((data) => void ptyInput(sessionId, data))
    const d2 = term.onBinary((data) => void ptyInputBinary(sessionId, data))
    const d3 = term.onResize(({ cols, rows }) => void rpc('session.resize', { session_id: sessionId, cols, rows }).catch(() => {}))
    const ro = new ResizeObserver(() => doFit())
    ro.observe(el)
    const un = onDaemonEvent((m) => {
      if (m.method === 'session.exited' && m.params?.session_id === sessionId) setExited(m.params.exit_code ?? -1)
    })
    return () => {
      disposed = true
      el.removeEventListener('keydown', keepCaretAtEnd, true)
      unbridgeHangul()
      el.removeEventListener('keydown', onPasteKey, true)
      el.removeEventListener('paste', dropNativePaste, true)
      ro.disconnect()
      d1.dispose()
      d2.dispose()
      d3.dispose()
      void un.then((f) => f())
      if (subId != null) void ptyDetach(sessionId, subId)
      term.dispose()
      termRef.current = null
    }
  }, [sessionId])

  useEffect(() => {
    if (active) termRef.current?.focus()
  }, [active])

  // 테마가 바뀌면 터미널 색도 바꾼다
  const termTheme = useTheme((s) => s.terminal)
  useEffect(() => {
    if (termRef.current) termRef.current.options.theme = termTheme
  }, [termTheme])

  // ⌘⇧= / ⌘⇧- 글자 크기: 바꾼 뒤 칸 수를 다시 맞춘다 (PTY 크기도 따라감)
  const size = useFontSize((s) => s.size)
  useEffect(() => {
    const t = termRef.current
    if (!t || t.options.fontSize === size) return
    t.options.fontSize = size
    fitRef.current?.()
  }, [size])

  return (
    <div
      className="terminal-wrap"
      data-session={sessionId}
      style={{ background: termTheme.background }}
      onDragOver={(e) => {
        if (!hasFiles(e)) return
        e.preventDefault()
        e.dataTransfer.dropEffect = 'copy'
      }}
      onDrop={(e) => {
        trace(`terminal onDrop session=${sessionId} hasFiles=${hasFiles(e)}`)
        if (!hasFiles(e)) return
        e.preventDefault()
        e.stopPropagation()
        void dropFiles(termRef.current, e.dataTransfer)
      }}
    >
      <div ref={ref} className="terminal-host" />
      {exited == null && <VoiceButton sessionId={sessionId} />}
      {exited != null && (
        <div className="terminal-exited">
          <span className="codicon codicon-debug-stop" /> 프로세스가 종료되었습니다 (code {exited})
        </div>
      )}
    </div>
  )
}
