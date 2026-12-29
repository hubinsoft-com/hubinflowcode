// 탭을 끌면 위쪽에 뜨는 스냅 레이아웃 바 (Windows 11 창 정리처럼): 칸에 놓으면 열린 탭 전체를 그 격자로 다시 배치한다
import { getPanelData, type DockviewApi, type SerializedDockview } from 'dockview-react'
import { useEffect, useRef, useState } from 'react'
import { dockApi } from '../dock'

/** 레이아웃 트리. 숫자는 칸 번호(읽는 순서: 왼→오, 위→아래) */
type Split = { dir: 'row' | 'col'; sizes: number[]; children: Cell[] }
type Cell = number | Split

export const SNAP_LAYOUTS: { id: string; title: string; root: Split }[] = [
  { id: 'halves', title: '반반', root: { dir: 'row', sizes: [1, 1], children: [0, 1] } },
  { id: 'two-thirds', title: '2 : 1', root: { dir: 'row', sizes: [2, 1], children: [0, 1] } },
  { id: 'thirds', title: '3열', root: { dir: 'row', sizes: [1, 1, 1], children: [0, 1, 2] } },
  { id: 'main-stack', title: '큰 칸 + 2', root: { dir: 'row', sizes: [1, 1], children: [0, { dir: 'col', sizes: [1, 1], children: [1, 2] }] } },
  {
    id: 'quad',
    title: '2 × 2',
    root: { dir: 'col', sizes: [1, 1], children: [{ dir: 'row', sizes: [1, 1], children: [0, 1] }, { dir: 'row', sizes: [1, 1], children: [2, 3] }] },
  },
  { id: 'rows', title: '위아래', root: { dir: 'col', sizes: [1, 1], children: [0, 1] } },
]

type Rect = { zone: number; x: number; y: number; w: number; h: number }

/** 썸네일용: 각 칸의 위치(0~1 비율) */
function rects(cell: Cell, x = 0, y = 0, w = 1, h = 1): Rect[] {
  if (typeof cell === 'number') return [{ zone: cell, x, y, w, h }]
  const total = cell.sizes.reduce((a, b) => a + b, 0)
  let off = 0
  return cell.children.flatMap((c, i) => {
    const f = cell.sizes[i] / total
    const r = cell.dir === 'row' ? rects(c, x + off * w, y, w * f, h) : rects(c, x, y + off * h, w, h * f)
    off += f
    return r
  })
}

/** 격자에 있는 탭들 (화면 순서: 위→아래, 왼→오, 그룹 안에서는 탭 순서) */
function gridPanelIds(api: DockviewApi): string[] {
  return api.groups
    .filter((g) => g.api.location.type === 'grid')
    .map((g) => ({ g, r: g.element.getBoundingClientRect() }))
    .sort((a, b) => a.r.top - b.r.top || a.r.left - b.r.left)
    .flatMap(({ g }) => g.panels.map((p) => p.id))
}

/** 열린 탭 전체를 레이아웃으로 다시 배치한다. 끌어 온 탭은 놓은 칸에, 나머지는 남은 칸에 차례로 하나씩 놓고,
 *  칸보다 탭이 많으면 남는 탭은 마지막 칸에 탭으로 쌓는다. 탭이 모자라면 빈 칸으로 둔다 (칸의 +로 채울 수 있다). */
export function applySnapLayout(layoutId: string, zone: number, panelId: string, api: DockviewApi | null = dockApi()) {
  const layout = SNAP_LAYOUTS.find((l) => l.id === layoutId)
  if (!api || !layout || !api.getPanel(panelId)) return
  const n = rects(layout.root).length
  const views: string[][] = Array.from({ length: n }, () => [])
  views[zone] = [panelId]
  const rest = [...Array(n).keys()].filter((z) => z !== zone)
  gridPanelIds(api)
    .filter((id) => id !== panelId)
    .forEach((id, i) => views[rest[Math.min(i, rest.length - 1)]].push(id))

  // 그룹 id는 dockview가 숫자로 매기므로 기존 최대값 다음부터 쓴다
  const maxId = Math.max(0, ...api.groups.map((g) => Number(g.id)).filter(Number.isFinite))
  const groupId = (z: number) => String(maxId + 1 + z)
  // size는 부모 방향의 길이(px): row의 자식은 너비, col의 자식은 높이
  const ser = (cell: Cell, w: number, h: number, size: number): any => {
    if (typeof cell === 'number') {
      const v = views[cell]
      return { type: 'leaf', size, data: { id: groupId(cell), views: v, ...(v.length ? { activeView: v[0] } : {}) } }
    }
    const total = cell.sizes.reduce((a, b) => a + b, 0)
    return {
      type: 'branch',
      size,
      data: cell.children.map((c, i) => {
        const f = cell.sizes[i] / total
        return cell.dir === 'row' ? ser(c, w * f, h, w * f) : ser(c, w, h * f, h * f)
      }),
    }
  }
  const root = layout.root
  const W = api.width
  const H = api.height
  const next: SerializedDockview = {
    ...api.toJSON(),
    grid: { root: ser(root, W, H, root.dir === 'row' ? H : W), width: W, height: H, orientation: (root.dir === 'row' ? 'HORIZONTAL' : 'VERTICAL') as any },
    activeGroup: groupId(zone),
  }
  api.fromJSON(next)
  api.getPanel(panelId)?.api.setActive()
}

/** 탭을 끄는 동안 편집기 영역 위쪽 가운데에 뜬다. 처음에는 작은 손잡이, 그 위로 끌고 오면 레이아웃들이 펼쳐진다 */
export function SnapBar() {
  const [dragging, setDragging] = useState<string | null>(null)
  const [open, setOpen] = useState(false)
  const [hot, setHot] = useState<string | null>(null)
  // dragenter/dragleave는 자식 사이를 오갈 때도 오고 WebKit은 relatedTarget을 비워 보내므로 깊이로 센다
  const depth = useRef(0)

  useEffect(() => {
    let off: { dispose(): void }[] = []
    let timer: number | undefined
    const attach = () => {
      const api = dockApi()
      if (!api) return void (timer = window.setTimeout(attach, 100))
      off = [
        api.onWillDragPanel((e) => {
          if (e.nativeEvent instanceof DragEvent) setDragging(e.panel.id)
        }),
        // dockview가 놓기를 처리하면 끌던 탭이 옮겨져 dragend가 window까지 오지 않을 수 있다
        api.onDidLayoutChange(() => end()),
      ]
    }
    const end = () => {
      depth.current = 0
      setDragging(null)
      setOpen(false)
      setHot(null)
    }
    attach()
    window.addEventListener('dragend', end)
    window.addEventListener('drop', end)
    return () => {
      window.clearTimeout(timer)
      off.forEach((d) => d.dispose())
      window.removeEventListener('dragend', end)
      window.removeEventListener('drop', end)
    }
  }, [])

  if (!dragging) return null
  const allow = (e: React.DragEvent) => {
    e.preventDefault()
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'
  }
  return (
    <div
      className={`snap-bar ${open ? 'open' : ''}`}
      onDragEnter={(e) => {
        allow(e)
        depth.current++
        setOpen(true)
      }}
      onDragOver={allow}
      onDragLeave={() => {
        if (--depth.current <= 0) {
          depth.current = 0
          setOpen(false)
          setHot(null)
        }
      }}
    >
      {!open ? (
        <span className="snap-handle">
          <span className="codicon codicon-layout" /> 여기로 끌어 격자로 정리
        </span>
      ) : (
        SNAP_LAYOUTS.map((l) => (
          <div key={l.id} className="snap-layout" title={l.title}>
            {rects(l.root).map((r) => {
              const key = `${l.id}:${r.zone}`
              return (
                <div
                  key={key}
                  data-snap={key}
                  className={`snap-zone ${hot === key ? 'hot' : ''}`}
                  style={{ left: `${r.x * 100}%`, top: `${r.y * 100}%`, width: `${r.w * 100}%`, height: `${r.h * 100}%` }}
                  onDragOver={(e) => {
                    allow(e)
                    setHot(key)
                  }}
                  onDrop={(e) => {
                    e.preventDefault()
                    const id = getPanelData()?.panelId ?? dragging
                    if (id) applySnapLayout(l.id, r.zone, id)
                  }}
                />
              )
            })}
          </div>
        ))
      )}
    </div>
  )
}
