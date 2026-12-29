// 음성 입력: 터미널 위에 떠 있는 마이크 버튼을 누르는 동안 녹음하고, 떼면 받아 적은 글을 그 세션의 입력창에 넣고 Enter까지 보낸다
import { useEffect } from 'react'
import { Channel, invoke } from '@tauri-apps/api/core'
import { create } from 'zustand'
import { rpc } from './ipc'
import { useStore } from './store'
import { dockApi } from './dock'

/** ask: 모델을 받을지 묻는 중 */
type Phase = 'idle' | 'ask' | 'starting' | 'recording' | 'transcribing'

interface VoiceState {
  phase: Phase
  /** 글을 넣을 세션 */
  target: number | null
  /** 최근 소리 크기 (0~1) */
  level: number
  /** 녹음을 시작한 시각 */
  since: number
  /** 버튼을 누르고 있는 녹음 (떼면 끝난다) */
  held: boolean
  /** 모델을 받는 중이면 진행률 (0~1) */
  download: number | null
}

export const useVoice = create<VoiceState>(() => ({ phase: 'idle', target: null, level: 0, since: 0, held: false, download: null }))

/** 이 시간이 지나면 녹음을 끝내고 받아 적는다 */
const MAX_MS = 5 * 60 * 1000
/** 이보다 짧게 눌렀다 떼면 말한 것이 아니라 그냥 누른 것으로 본다 */
const TAP_MS = 300
const HOLD_HINT = '마이크 버튼을 누르고 있는 동안 말하세요. 떼면 글로 바뀌어 전송됩니다'

const toast = (m: string) => useStore.getState().showToast(m)

/** 지금 녹음. 취소하면 null이 되어, 늦게 온 결과를 버린다 */
let current: { sessionId: number; id?: number; released?: boolean } | null = null

/** 글을 넣을 세션: 커서가 있는 터미널, 없으면 열려 있는 탭 */
function targetSession(): number | null {
  const focused = document.activeElement?.closest<HTMLElement>('.terminal-wrap')?.dataset.session
  if (focused) return Number(focused)
  return (dockApi()?.activePanel?.params as { sessionId?: number } | undefined)?.sessionId ?? null
}

/** 녹음 시작 ↔ 끝내고 전송 */
export async function toggleVoice(sessionId = targetSession()): Promise<void> {
  const { phase, download } = useVoice.getState()
  if (phase === 'recording') return finish()
  if (phase !== 'idle') return
  if (download != null) return toast('음성 모델을 받는 중입니다')
  if (sessionId == null) return toast('먼저 에이전트나 터미널 탭을 선택하세요')
  if (useStore.getState().sessions.find((s) => s.id === sessionId)?.exit_code != null) return toast('이미 끝난 세션입니다')
  const mine: NonNullable<typeof current> = { sessionId }
  current = mine
  useVoice.setState({ phase: 'starting', target: sessionId, level: 0 })
  // 보낸 뒤 바로 이어서 칠 수 있게
  document.querySelector<HTMLElement>(`.terminal-wrap[data-session="${sessionId}"] .xterm-helper-textarea`)?.focus()
  try {
    const ready = await invoke<boolean>('voice_ready')
    if (current !== mine) return
    if (!ready) return useVoice.setState({ phase: 'ask' })
    const onLevel = new Channel<number>()
    onLevel.onmessage = (level) => useVoice.setState({ level })
    const id = await invoke<number>('voice_start', { onLevel })
    // 마이크 허용을 묻는 동안 취소했으면 바로 끈다
    if (current !== mine) return await invoke<void>('voice_cancel', { id })
    // 마이크가 열리기 전에 손을 뗐다
    if (mine.released) {
      reset()
      toast(HOLD_HINT)
      return await invoke<void>('voice_cancel', { id })
    }
    mine.id = id
    useVoice.setState({ phase: 'recording', since: Date.now() })
  } catch (e) {
    if (current === mine) reset()
    toast(String(e))
  }
}

/** 마이크 버튼을 누르는 동안 녹음하고, 떼면 글로 바꿔 전송한다 */
function holdVoice(sessionId: number) {
  void toggleVoice(sessionId)
  const mine = current
  if (!mine || useVoice.getState().phase !== 'starting') return
  useVoice.setState({ held: true })
  // 누른 채 탭을 옮기면 버튼이 사라지므로 떼는 것은 창에서 받는다. 다른 앱으로 넘어가면 뗀 것으로 본다
  const held = new AbortController()
  const release = () => {
    held.abort()
    if (current !== mine) return
    const { phase, since } = useVoice.getState()
    if (phase === 'starting') mine.released = true
    else if (phase === 'recording' && Date.now() - since < TAP_MS) {
      cancelVoice()
      toast(HOLD_HINT)
    } else if (phase === 'recording') void finish()
  }
  window.addEventListener('pointerup', release, { capture: true, signal: held.signal })
  window.addEventListener('pointercancel', release, { capture: true, signal: held.signal })
  window.addEventListener('blur', release, { signal: held.signal })
}

async function finish() {
  const mine = current
  if (mine?.id == null) return
  useVoice.setState({ phase: 'transcribing' })
  try {
    const text = await invoke<string>('voice_stop', { id: mine.id })
    if (current !== mine) return
    if (!text) toast('들린 말이 없습니다. 마이크가 켜져 있는지 확인하세요')
    else await rpc('session.send_text', { session_id: mine.sessionId, text, submit: true })
  } catch (e) {
    toast(String(e))
  } finally {
    if (current === mine) reset()
  }
}

export function cancelVoice() {
  const id = current?.id
  reset()
  if (id != null) void invoke('voice_cancel', { id })
}

function reset() {
  current = null
  useVoice.setState({ phase: 'idle', target: null, level: 0, held: false })
}

async function downloadModel() {
  reset()
  useVoice.setState({ download: 0 })
  const onProgress = new Channel<number>()
  onProgress.onmessage = (p) => useVoice.getState().download != null && useVoice.setState({ download: p })
  try {
    await invoke('voice_download', { onProgress })
    toast('음성 입력 준비가 끝났습니다. 마이크 버튼을 누른 채 말하세요')
  } catch (e) {
    toast(String(e))
  } finally {
    useVoice.setState({ download: null })
  }
}

/** 터미널 오른쪽 아래에 떠 있는 마이크 버튼: 누르는 동안 이 세션에 말하고, 떼면 전송 */
export function VoiceButton({ sessionId }: { sessionId: number }) {
  const on = useVoice((s) => s.phase === 'recording' && s.target === sessionId)
  return (
    <button className={`voice-button ${on ? 'voice-on' : ''}`} title="누르고 있는 동안 음성 입력" onMouseDown={(e) => e.preventDefault()} onPointerDown={(e) => e.button === 0 && holdVoice(sessionId)}>
      <span className={`codicon codicon-${on ? 'mic-filled' : 'mic'}`} />
    </button>
  )
}

/** 화면 아래 가운데의 녹음·변환·내려받기 표시 */
export function VoiceOverlay() {
  const { phase, level, since, held, download } = useVoice()
  const active = phase !== 'idle'

  // Esc는 녹음만 취소한다 (터미널로 보내면 에이전트가 하던 일이 멈춘다)
  useEffect(() => {
    if (!active) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.isComposing) return
      e.preventDefault()
      e.stopImmediatePropagation()
      cancelVoice()
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [active])

  useEffect(() => {
    if (phase !== 'recording') return
    const t = window.setTimeout(() => void finish(), MAX_MS)
    return () => window.clearTimeout(t)
  }, [phase])

  if (!active && download == null) return null
  // 말소리는 대개 0.02~0.3이라 로그로 넓혀 보여 준다
  const meter = Math.min(1, Math.max(0, 1 + Math.log10(Math.max(level, 1e-3)) / 2))
  const seconds = Math.floor((Date.now() - since) / 1000)
  return (
    // 눌러도 터미널의 커서를 빼앗지 않는다
    <div className="voice" onMouseDown={(e) => e.preventDefault()}>
      {phase === 'recording' ? (
        <>
          <span className="codicon codicon-mic voice-on" />
          <span className="voice-meter"><span style={{ width: `${meter * 100}%` }} /></span>
          <span className="voice-time">{Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')}</span>
          {held ? (
            <span className="voice-hint">떼면 전송 · Esc 취소</span>
          ) : (
            <>
              <button className="voice-ok" onClick={() => void finish()}>전송</button>
              <button onClick={cancelVoice}>취소 (Esc)</button>
            </>
          )}
        </>
      ) : phase === 'ask' ? (
        <>
          <span className="codicon codicon-cloud-download" /> 받아쓰기 모델(1.4GB)을 한 번 받아야 합니다. 음성은 이 컴퓨터 안에서만 처리합니다.
          <button className="voice-ok" onClick={() => void downloadModel()}>받기</button>
          <button onClick={cancelVoice}>취소</button>
        </>
      ) : active ? (
        <>
          <span className="codicon codicon-loading codicon-modifier-spin" /> {phase === 'starting' ? '마이크를 여는 중' : '받아 적는 중'}
        </>
      ) : (
        <>
          <span className="codicon codicon-cloud-download" /> 음성 모델 받는 중 {Math.floor(download! * 100)}%
          <button onClick={() => void invoke('voice_download_cancel')}>취소</button>
        </>
      )}
    </div>
  )
}
