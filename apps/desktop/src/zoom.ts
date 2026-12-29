// 편집기·터미널 글자 크기 (⌘⇧= 크게, ⌘⇧- 작게, ⌘⇧0 기본) — 열린 편집기·터미널에 바로 적용하고 기억한다
import { create } from 'zustand'
import { monaco } from './monaco'
import { useStore } from './store'

export const FONT_DEFAULT = 13
const MIN = 8
const MAX = 32
const KEY = 'hfc.fontSize'
const clamp = (n: number) => Math.max(MIN, Math.min(MAX, Math.round(n)))

export const useFontSize = create<{ size: number }>(() => ({ size: clamp(Number(localStorage.getItem(KEY)) || FONT_DEFAULT) }))

export const fontSize = () => useFontSize.getState().size

export function setFontSize(n: number) {
  const size = clamp(n)
  localStorage.setItem(KEY, String(size))
  useFontSize.setState({ size })
  // 터미널은 TerminalView가 구독해 바꾼다
  for (const e of monaco.editor.getEditors()) e.updateOptions({ fontSize: size })
  for (const d of monaco.editor.getDiffEditors()) d.updateOptions({ fontSize: size })
  useStore.getState().showToast(`글자 크기 ${size}px${size === FONT_DEFAULT ? ' (기본)' : ''}`)
}

export const zoomIn = () => setFontSize(fontSize() + 1)
export const zoomOut = () => setFontSize(fontSize() - 1)
export const zoomReset = () => setFontSize(FONT_DEFAULT)
