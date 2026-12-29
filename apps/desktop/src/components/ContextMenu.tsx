// 우클릭 메뉴 (VS Code식: 구분선·단축키 표시·비활성 항목, 키보드 탐색, 화면 밖으로 나가지 않게 위치 보정)
import { useEffect, useLayoutEffect, useRef, useState } from 'react'

export type MenuItem = { label: string; keys?: string; disabled?: boolean; run: () => void } | 'sep'

export function ContextMenu({ x, y, items, onClose }: { x: number; y: number; items: MenuItem[]; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState({ left: x, top: y })
  useLayoutEffect(() => {
    const r = ref.current?.getBoundingClientRect()
    if (!r) return
    setPos({ left: Math.max(4, Math.min(x, window.innerWidth - r.width - 4)), top: Math.max(4, Math.min(y, window.innerHeight - r.height - 4)) })
    // 키보드로 바로 고를 수 있게 첫 항목에 포커스
    ref.current?.querySelector<HTMLButtonElement>('.ctx-item:not(:disabled)')?.focus()
  }, [x, y])
  useEffect(() => {
    window.addEventListener('blur', onClose)
    return () => window.removeEventListener('blur', onClose)
  }, [onClose])
  // 구분선이 연달아 오거나 처음·끝에 오지 않게 정리
  const shown = items.filter((it, i, a) => it !== 'sep' || (i > 0 && i < a.length - 1 && a[i - 1] !== 'sep'))

  const move = (dir: 1 | -1 | 'first' | 'last') => {
    const list = [...(ref.current?.querySelectorAll<HTMLButtonElement>('.ctx-item:not(:disabled)') ?? [])]
    if (list.length === 0) return
    const i = list.indexOf(document.activeElement as HTMLButtonElement)
    const next = dir === 'first' ? 0 : dir === 'last' ? list.length - 1 : (i + dir + list.length) % list.length
    list[next].focus()
  }
  const onKeyDown = (e: React.KeyboardEvent) => {
    // 뒤의 트리·편집기에 키가 가지 않게 한다
    e.stopPropagation()
    if (e.key === 'Escape') onClose()
    else if (e.key === 'ArrowDown') move(1)
    else if (e.key === 'ArrowUp') move(-1)
    else if (e.key === 'Home') move('first')
    else if (e.key === 'End') move('last')
    else if (e.key === 'Tab') move(e.shiftKey ? -1 : 1)
    else return
    e.preventDefault()
  }

  return (
    <div
      className="ctx-backdrop"
      onMouseDown={(e) => {
        e.stopPropagation()
        onClose()
      }}
      onContextMenu={(e) => {
        // 메뉴가 열린 채 다른 곳을 우클릭하면: 닫고 그 아래 요소의 메뉴를 연다 (VS Code와 같음)
        e.preventDefault()
        e.stopPropagation()
        const { clientX, clientY } = e
        onClose()
        window.setTimeout(() => {
          document.elementFromPoint(clientX, clientY)?.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX, clientY }))
        }, 0)
      }}
      onKeyDown={onKeyDown}
    >
      <div
        ref={ref}
        className="ctx-menu"
        role="menu"
        style={pos}
        onMouseDown={(e) => e.stopPropagation()}
        onContextMenu={(e) => {
          e.preventDefault()
          e.stopPropagation()
        }}
      >
        {shown.map((it, i) =>
          it === 'sep' ? (
            <div key={i} className="ctx-sep" />
          ) : (
            <button
              key={i}
              role="menuitem"
              className="ctx-item"
              disabled={it.disabled}
              onMouseEnter={(e) => e.currentTarget.focus()}
              onClick={() => {
                onClose()
                it.run()
              }}
            >
              <span>{it.label}</span>
              {it.keys && <span className="ctx-keys">{it.keys}</span>}
            </button>
          ),
        )}
      </div>
    </div>
  )
}
