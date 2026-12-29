// 편집기 영역: dockview 그룹·탭·분할. 탭 종류는 터미널(에이전트·셸), 이후 파일·diff가 추가된다
import { DockviewReact, themeDark, type IDockviewHeaderActionsProps, type IDockviewPanelHeaderProps, type IDockviewPanelProps } from 'dockview-react'
import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { ContextMenu, type MenuItem } from './ContextMenu'
import { closePanel, closePanels, closeSessionTab, guard, spawnInWorkspace, splitPanel } from '../commands'
import { rpc } from '../ipc'
import { setDockApi } from '../dock'
import { useStore } from '../store'
import { StatusIcon, installFocusReporting } from '../status'
import { TerminalView } from './TerminalView'
import { DiffView, EditorView } from './EditorView'
import { ReviewView } from './ReviewView'
import { confirmClose, useFileState } from '../editors'
import { SnapBar } from './SnapLayouts'
import { FileIcon } from './FileIcon'
import { keyLabel } from '../platform'

function TerminalPanel(props: IDockviewPanelProps<{ sessionId: number }>) {
  const [active, setActive] = useState(props.api.isActive)
  useEffect(() => {
    const d = props.api.onDidActiveChange((e) => setActive(e.isActive))
    return () => d.dispose()
  }, [props.api])
  return <TerminalView sessionId={props.params.sessionId} active={active} />
}

function EditorPanel(props: IDockviewPanelProps<{ path: string }>) {
  const [active, setActive] = useState(props.api.isActive)
  useEffect(() => {
    const d = props.api.onDidActiveChange((e) => setActive(e.isActive))
    return () => d.dispose()
  }, [props.api])
  return <EditorView path={props.params.path} active={active} />
}

function DiffPanel(props: IDockviewPanelProps<{ original: string; modified: string; readOnly?: boolean }>) {
  return <DiffView original={props.params.original} modified={props.params.modified} readOnly={props.params.readOnly} />
}

function ReviewPanel(props: IDockviewPanelProps<{ root: string; reviewPath: string; base: string; workspaceId: number }>) {
  return <ReviewView {...props.params} />
}

/** 탭 줄 끝의 +: 이 그룹에 에이전트·터미널 탭을 바로 추가 (Herdr처럼) */
function AddTabButton(props: IDockviewHeaderActionsProps) {
  const ref = useRef<HTMLButtonElement>(null)
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)
  const hasWorkspace = useStore((s) => s.activeWorkspaceId != null)
  if (!hasWorkspace) return null
  const groupId = props.group.id
  const open = async () => {
    const profiles = await rpc<{ name: string; label?: string }[]>('agent.profiles').catch(() => [])
    const r = ref.current!.getBoundingClientRect()
    setMenu({
      x: r.left,
      y: r.bottom + 2,
      items: [
        ...profiles.map((p): MenuItem => ({ label: p.label ?? p.name, run: () => void guard(() => spawnInWorkspace('agent', p.name, undefined, groupId)) })),
        'sep',
        { label: '터미널', run: () => void guard(() => spawnInWorkspace('shell', undefined, undefined, groupId)) },
      ],
    })
  }
  return (
    <>
      <button ref={ref} className="tab-add" title="새 에이전트·터미널" onClick={() => void open()}>
        <span className="codicon codicon-add" />
      </button>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => setMenu(null)} />}
    </>
  )
}

const components = { terminal: TerminalPanel, editor: EditorPanel, diff: DiffPanel, review: ReviewPanel }

/** 탭 우클릭 메뉴 (VS Code식): 닫기·기타/오른쪽/모두 닫기, 좌우·상하로 나누기 */
function useTabMenu(props: IDockviewPanelHeaderProps<any>) {
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null)
  const onContextMenu = (e: React.MouseEvent) => {
    e.preventDefault()
    e.stopPropagation()
    setMenu({ x: e.clientX, y: e.clientY })
  }
  if (!menu) return { onContextMenu, element: null }
  const panel = props.api.group.panels.find((p) => p.id === props.api.id)
  const all = props.api.group.panels
  const idx = all.findIndex((p) => p.id === props.api.id)
  const alone = all.length <= 1
  const items: MenuItem[] = panel
    ? [
        { label: '닫기', keys: keyLabel('⌘W'), run: () => closePanel(panel) },
        { label: '기타 항목 닫기', disabled: alone, run: () => void closePanels(all.filter((p) => p.id !== panel.id)) },
        { label: '오른쪽에 있는 항목 닫기', disabled: idx >= all.length - 1, run: () => void closePanels(all.slice(idx + 1)) },
        { label: '모두 닫기', run: () => void closePanels([...all]) },
        'sep',
        { label: alone ? '좌우로 나누기 (오른쪽에 새 터미널)' : '좌우로 나누기', run: () => splitPanel(panel, 'right') },
        { label: alone ? '상하로 나누기 (아래에 새 터미널)' : '상하로 나누기', run: () => splitPanel(panel, 'below') },
      ]
    : []
  // 탭(드래그 가능한 dockview 요소) 바깥 body에 띄워 메뉴를 누를 때 탭 드래그·활성화가 일어나지 않게 한다
  return { onContextMenu, element: createPortal(<ContextMenu x={menu.x} y={menu.y} items={items} onClose={() => setMenu(null)} />, document.body) }
}

/** 파일 탭: 더티 표시(●) + 닫을 때 저장 확인 */
function FileTab(props: IDockviewPanelHeaderProps<{ path: string }>) {
  const path = props.params.path
  const dirty = useFileState((s) => s.dirty[path])
  const conflict = useFileState((s) => s.conflict[path])
  const close = () => confirmClose(path, () => props.api.close())
  const menu = useTabMenu(props)
  return (
    <div className="session-tab" title={path} onMouseDown={(e) => e.button === 1 && close()} onContextMenu={menu.onContextMenu}>
      {menu.element}
      {conflict ? <span className="codicon codicon-warning st-blocked" /> : <FileIcon name={path.split('/').pop()!} />}
      <span className="session-tab-title">{path.split('/').pop()}</span>
      <span
        className={`codicon ${dirty ? 'codicon-circle-filled dirty' : 'codicon-close'} session-tab-close`}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation()
          close()
        }}
      />
    </div>
  )
}

function AnyTab(props: IDockviewPanelHeaderProps<any>) {
  if (props.params?.path) return <FileTab {...props} />
  if (props.params?.sessionId != null) return <SessionTab {...props} />
  return <DiffTab {...props} />
}

/** 비교·리뷰 탭 */
function DiffTab(props: IDockviewPanelHeaderProps<any>) {
  const menu = useTabMenu(props)
  const review = props.params?.reviewPath
  return (
    <div className="session-tab" title={review ? `리뷰: ${review}` : undefined} onContextMenu={menu.onContextMenu}>
      {menu.element}
      <span className="codicon codicon-diff" />
      <span className="session-tab-title">{review ? `${props.api.title} (리뷰)` : props.api.title}</span>
      <span className="codicon codicon-close session-tab-close" onClick={() => props.api.close()} />
    </div>
  )
}

/** 탭: 상태 아이콘 + 제목 + 닫기 */
function SessionTab(props: IDockviewPanelHeaderProps<{ sessionId: number }>) {
  const s = useStore((st) => st.sessions.find((x) => x.id === props.params.sessionId))
  const title = s ? (s.title && s.title.length < 30 ? `${s.name} · ${s.title}` : s.name) : props.api.title
  const menu = useTabMenu(props)
  return (
    <div className="session-tab" onMouseDown={(e) => e.button === 1 && void closeSessionTab(props.params.sessionId)} onContextMenu={menu.onContextMenu}>
      {menu.element}
      {s?.status ? <StatusIcon state={s.status.state} /> : <span className={`codicon codicon-${s?.kind === 'agent' ? 'hubot' : 'terminal'}`} />}
      <span className="session-tab-title">{title}</span>
      <span
        className="codicon codicon-close session-tab-close"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation()
          void closeSessionTab(props.params.sessionId)
        }}
      />
    </div>
  )
}

export function EditorArea() {
  return (
    <div className="dock-wrap">
      <DockviewReact
        className="dock"
        theme={themeDark}
        components={components}
        defaultTabComponent={AnyTab}
        leftHeaderActionsComponent={AddTabButton}
        onReady={(e) => {
          setDockApi(e.api)
          installFocusReporting()
        }}
      />
      <SnapBar />
    </div>
  )
}
