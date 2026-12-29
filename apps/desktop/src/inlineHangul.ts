// Apple 두벌식의 인라인 한글 입력을 xterm.js가 아는 조합(composition) 이벤트로 번역한다
//
// WKWebView에서 Apple 한글 입력기는 조합 이벤트를 쓰지 않는다. 'ㅇ'을 insertText로 넣고 '우' → '워'를
// insertReplacementText(앞 글자 교체)로 바꾼다. xterm.js는 교체를 무시하므로 '워'를 치면 'ㅇ'만 전송됐다.
// (구름 등 조합 이벤트를 쓰는 입력기는 여기서 손대지 않는다)
import type { Terminal } from '@xterm/xterm'

const HANGUL = /^[ᄀ-ᇿ㄰-㆏가-힣]$/
/** 눌러도 조합이 이어지는 키: Shift·Ctrl·Alt·CapsLock·입력기 처리 중 (xterm CompositionHelper와 같은 목록) */
const KEEPS_COMPOSING = [16, 17, 18, 20, 229]

/** `el`은 xterm textarea의 상위 요소 — capture로 받아 xterm보다 먼저 처리한다. 반환: 해제 함수 */
export function bridgeInlineHangul(term: Terminal, el: HTMLElement): () => void {
  const ta = term.textarea!
  /** 아직 확정하지 않은 글자. 없으면 null */
  let pending: string | null = null
  let own = false
  const fire = (type: string, data: string) => {
    own = true
    ta.dispatchEvent(new CompositionEvent(type, { data, bubbles: true }))
    own = false
  }
  const end = () => {
    if (pending == null) return
    const data = pending
    pending = null
    fire('compositionend', data)
  }

  const onBeforeInput = (e: InputEvent) => {
    if (e.isComposing || !e.data || !HANGUL.test(e.data)) return
    if (e.inputType === 'insertText') {
      end()
      fire('compositionstart', '')
    } else if (e.inputType !== 'insertReplacementText' || pending == null) return
    pending = e.data
    fire('compositionupdate', e.data)
  }
  // 첫 자모(insertText)를 xterm이 바로 보내지 않게 한다 — 확정될 때 조합 결과로 나간다
  const onInput = (e: Event) => {
    if (pending != null && (e as InputEvent).inputType === 'insertText') e.stopPropagation()
  }
  const onKeyDown = (e: KeyboardEvent) => {
    if (!KEEPS_COMPOSING.includes(e.keyCode)) end()
  }
  const onCompositionStart = () => {
    if (!own) end()
  }
  // xterm은 포커스를 잃으면 textarea를 비우고 나서 조합 결과를 읽으므로, 그 전에 직접 보낸다
  const onBlur = () => {
    const data = pending
    end()
    if (data) term.input(data)
  }

  el.addEventListener('beforeinput', onBeforeInput, true)
  el.addEventListener('input', onInput, true)
  el.addEventListener('keydown', onKeyDown, true)
  el.addEventListener('compositionstart', onCompositionStart, true)
  el.addEventListener('blur', onBlur, true)
  return () => {
    el.removeEventListener('beforeinput', onBeforeInput, true)
    el.removeEventListener('input', onInput, true)
    el.removeEventListener('keydown', onKeyDown, true)
    el.removeEventListener('compositionstart', onCompositionStart, true)
    el.removeEventListener('blur', onBlur, true)
  }
}
