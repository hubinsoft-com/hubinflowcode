// VS Code식 빠른 입력 (명령 팔레트, 선택 목록, 텍스트 입력). 한글 조합 중 Enter는 무시한다
import { useEffect, useMemo, useRef, useState } from 'react'
import { useStore, type QuickItem } from '../store'

function score(item: QuickItem, q: string) {
  if (!q) return 1
  const hay = `${item.label} ${item.description ?? ''}`.toLowerCase()
  const needle = q.toLowerCase()
  if (hay.includes(needle)) return 2 + (item.label.toLowerCase().startsWith(needle) ? 1 : 0)
  // 순서대로 글자가 들어 있으면 약한 일치
  let i = 0
  for (const ch of hay) if (ch === needle[i]) i++
  return i === needle.length ? 1 : 0
}

export function QuickInput() {
  const quick = useStore((s) => s.quick)
  const close = () => useStore.getState().openQuick(null)
  const [text, setText] = useState('')
  const [sel, setSel] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)
  const [dynamic, setDynamic] = useState<QuickItem[] | null>(null)

  useEffect(() => {
    setText(quick?.value ?? '')
    setSel(0)
    setDynamic(null)
    if (quick) setTimeout(() => inputRef.current?.select(), 0)
  }, [quick])

  useEffect(() => {
    if (!quick?.onQuery) return
    let live = true
    void quick.onQuery(text).then((items) => live && (setDynamic(items), setSel(0)))
    return () => {
      live = false
    }
  }, [quick, text])

  const items = useMemo(() => {
    if (quick?.onQuery) return dynamic ?? []
    if (!quick?.items) return []
    return quick.items
      .map((it) => ({ it, s: score(it, text) }))
      .filter((x) => x.s > 0)
      .sort((a, b) => b.s - a.s)
      .map((x) => x.it)
  }, [quick, text, dynamic])

  if (!quick) return null
  const accept = (item: QuickItem | null) => {
    const q = quick
    close()
    q.onAccept(item, text)
  }

  return (
    <div className="quick-backdrop" onMouseDown={close}>
      <div className="quick" onMouseDown={(e) => e.stopPropagation()}>
        <input
          ref={inputRef}
          value={text}
          placeholder={quick.placeholder}
          onChange={(e) => {
            setText(e.target.value)
            setSel(0)
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return
            if (e.key === 'Escape') close()
            else if (e.key === 'ArrowDown') {
              e.preventDefault()
              setSel((s) => Math.min(s + 1, items.length - 1))
            } else if (e.key === 'ArrowUp') {
              e.preventDefault()
              setSel((s) => Math.max(s - 1, 0))
            } else if (e.key === 'Enter') {
              e.preventDefault()
              accept(quick.textOnly ? null : items[sel] ?? null)
            }
          }}
        />
        {!quick.textOnly && (
          <div className="quick-list">
            {items.map((it, i) => (
              <div key={it.id} className={`quick-item ${i === sel ? 'selected' : ''}`} onMouseEnter={() => setSel(i)} onClick={() => accept(it)}>
                {it.icon && <span className={`codicon codicon-${it.icon}`} />}
                <span className="quick-label">{it.label}</span>
                {it.description && <span className="quick-desc">{it.description}</span>}
              </div>
            ))}
            {items.length === 0 && <div className="quick-item dim">일치하는 항목 없음</div>}
          </div>
        )}
      </div>
    </div>
  )
}
