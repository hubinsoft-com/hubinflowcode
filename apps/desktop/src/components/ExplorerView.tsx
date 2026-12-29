// Explorer 뷰: 워크스페이스 파일 트리 (지연 로딩, gitignore 흐림, git 상태 색, VS Code와 같은 우클릭 메뉴·단축키·제자리 이름 편집)
import { FileIcon } from './FileIcon'
import { useCallback, useEffect, useRef, useState } from 'react'
import { create } from 'zustand'
import { copyText, isRemote, onDaemonEvent, revealPath, rpc } from '../ipc'
import { activeWorkspace, useStore } from '../store'
import { openCompare, openFile, openFileToSide, pathMoved } from '../editors'
import { openSessionPanel } from '../dock'
import type { SessionInfo } from '../proto/SessionInfo'
import { ContextMenu, type MenuItem } from './ContextMenu'
import { HFC_PATH_MIME } from './TerminalView'
import { isMac, keyLabel, modKey } from '../platform'

interface Entry {
  name: string
  path: string
  is_dir: boolean
  ignored: boolean
}

type Editing = { kind: 'new'; dir: string; isDir: boolean } | { kind: 'rename'; entry: Entry }

/** 탐색기 클립보드(잘라내기·복사)와 비교 대상 — 뷰를 바꿔도 유지된다 */
const useExplorerClip = create<{ clip: { path: string; cut: boolean; isDir: boolean } | null; compare: string | null }>(() => ({ clip: null, compare: null }))

/** 폴더 경로를 glob에 넣을 때 특수 문자를 글자 그대로 맞추도록 감싼다 (VS Code와 같음, 예: Next.js의 [id] 폴더) */
const globEscape = (p: string) => p.replace(/[[\]{}*?]/g, (c) => `[${c}]`)

/** 이름 검사 (VS Code 탐색기와 같은 규칙). 문제가 없으면 null */
function nameError(name: string, siblings: Entry[], self: string | null, allowNested: boolean): string | null {
  if (name.startsWith('/')) return '이름은 /로 시작할 수 없습니다.'
  const parts = name.split('/')
  if (!allowNested && parts.length > 1) return '이름에 /를 쓸 수 없습니다.'
  if (parts.some((x) => x === '' || x === '.' || x === '..')) return `'${name}'은(는) 올바른 파일·폴더 이름이 아닙니다.`
  const first = parts[0].toLowerCase()
  if (siblings.some((e) => e.name.toLowerCase() === first && e.name !== self && !(parts.length > 1 && e.is_dir)))
    return `이 위치에 '${parts[0]}' 파일 또는 폴더가 이미 있습니다. 다른 이름을 선택하세요.`
  return null
}

const gitClass = (code?: string) => {
  if (!code) return ''
  if (code.includes('?')) return 'git-untracked'
  if (code.includes('A')) return 'git-added'
  if (code.includes('D')) return 'git-deleted'
  if (code.includes('U')) return 'git-conflict'
  return 'git-modified'
}

/** 워크스페이스별 펼친 폴더 (다른 뷰에 갔다 와도 유지 — VS Code와 같음) */
const openCache = new Map<string, Record<string, boolean>>()

const parentOf = (p: string) => p.slice(0, p.lastIndexOf('/'))
const toast = (e: unknown) => useStore.getState().showToast(String(e))

export function ExplorerView() {
  const ws = useStore(activeWorkspace)
  const [children, setChildren] = useState<Record<string, Entry[]>>({})
  const [open, setOpen] = useState<Record<string, boolean>>({})
  const [git, setGit] = useState<Record<string, string>>({})
  const [selected, setSelected] = useState<string | null>(null)
  const [editing, setEditing] = useState<Editing | null>(null)
  const [menu, setMenu] = useState<{ x: number; y: number; entry: Entry | null } | null>(null)
  const [remote, setRemote] = useState(false)
  const { clip, compare } = useExplorerClip()
  const treeRef = useRef<HTMLDivElement>(null)
  const root = ws?.path ?? null

  useEffect(() => void isRemote().then(setRemote), [])

  const load = useCallback(async (dir: string) => {
    const list = await rpc<Entry[]>('fs.list', { path: dir }).catch(() => [])
    setChildren((c) => ({ ...c, [dir]: list }))
  }, [])
  const loadGit = useCallback(async () => {
    if (!root) return
    setGit(await rpc<Record<string, string>>('git.status', { root }).catch(() => ({})))
  }, [root])

  useEffect(() => {
    setChildren({})
    const saved = (root && openCache.get(root)) || {}
    setOpen(saved)
    setEditing(null)
    if (root) {
      void load(root)
      for (const d of Object.keys(saved)) if (saved[d]) void load(d)
      void loadGit()
    }
  }, [root])
  useEffect(() => {
    if (root) openCache.set(root, open)
  }, [root, open])

  // 파일 변경 → 열린 디렉터리만 다시 읽기
  useEffect(() => {
    let t: number | undefined
    const un = onDaemonEvent((m) => {
      if (m.method !== 'fs.changed' || m.params?.root !== root) return
      window.clearTimeout(t)
      t = window.setTimeout(() => {
        const dirs = new Set<string>([root!])
        for (const p of m.params.paths as string[]) dirs.add(parentOf(p))
        for (const d of dirs) if (d === root || open[d]) void load(d)
        void loadGit()
      }, 200)
    })
    return () => void un.then((f) => f())
  }, [root, open])

  if (!ws || !root) return <div className="empty-hint">열린 워크스페이스가 없습니다.</div>

  const rel = (p: string) => (p === root ? '' : p.slice(root.length + 1))
  const dirHasChange = (p: string) => Object.keys(git).some((k) => k.startsWith(rel(p) + '/'))
  const findEntry = (path: string | null) => (path ? Object.values(children).flat().find((e) => e.path === path) ?? null : null)
  /** 항목이 가리키는 폴더 (폴더면 자기, 파일이면 부모, 없으면 루트) */
  const dirOf = (e: Entry | null) => (e ? (e.is_dir ? e.path : parentOf(e.path)) : root)
  // 메뉴가 닫힌 뒤 트리로 포커스를 돌린다 — 방금 연 이름 입력칸이 있으면 그대로 둔다 (포커스를 뺏으면 입력이 바로 확정된다)
  const focusTree = () =>
    window.setTimeout(() => {
      if (!treeRef.current?.querySelector('input.tree-edit')) treeRef.current?.focus()
    }, 0)
  /** 사용자가 다른 곳(편집기·터미널)으로 포커스를 옮겼으면 뺏지 않는다 */
  const refocusIfIdle = () => {
    const a = document.activeElement
    if (!a || a === document.body || treeRef.current?.contains(a)) focusTree()
  }
  const expand = (dir: string) => {
    if (dir === root) return
    setOpen((o) => ({ ...o, [dir]: true }))
    if (!children[dir]) void load(dir)
  }

  // ---------- 동작 (VS Code 탐색기 명령과 같은 것들) ----------
  const newEntry = (e: Entry | null, isDir: boolean) => {
    const dir = dirOf(e)
    expand(dir)
    setEditing({ kind: 'new', dir, isDir })
  }
  const commitNew = async (dir: string, isDir: boolean, name: string) => {
    const path = `${dir}/${name}`
    await rpc('fs.create', { path, is_dir: isDir })
    await load(dir)
    setSelected(path)
    if (!isDir) await openFile(path)
  }
  const commitRename = async (e: Entry, name: string) => {
    const to = `${parentOf(e.path)}/${name}`
    await rpc('fs.rename', { from: e.path, to })
    await load(parentOf(e.path))
    movedPaths(e.path, to)
    setSelected(to)
    await pathMoved(e.path, to)
  }
  const trashEntry = (e: Entry) => {
    useStore.getState().openQuick({
      placeholder: `'${e.name}'을(를) 삭제할까요? 휴지통에서 복원할 수 있습니다.`,
      items: [
        { id: 'yes', label: '휴지통으로 이동', icon: 'trash' },
        { id: 'no', label: '취소', icon: 'close' },
      ],
      onAccept: (item) => {
        if (item?.id !== 'yes') return focusTree()
        void rpc('fs.trash', { path: e.path })
          .then(() => load(parentOf(e.path)))
          .catch(toast)
          .finally(refocusIfIdle)
      },
    })
  }
  /** 폴더가 옮겨지면 펼침 상태·선택·클립보드·비교 대상의 경로도 따라가게 한다 */
  const movedPaths = (from: string, to: string) => {
    const remap = (p: string) => (p === from || p.startsWith(from + '/') ? to + p.slice(from.length) : p)
    setOpen((o) => {
      const n: Record<string, boolean> = {}
      for (const [k, v] of Object.entries(o)) n[remap(k)] = v
      for (const [k, v] of Object.entries(n)) if (v && k !== from && (k === to || k.startsWith(to + '/'))) void load(k)
      return n
    })
    const { clip: c, compare: cmp } = useExplorerClip.getState()
    useExplorerClip.setState({ clip: c ? { ...c, path: remap(c.path) } : null, compare: cmp ? remap(cmp) : null })
  }
  const setClip = (e: Entry, cut: boolean) => useExplorerClip.setState({ clip: { path: e.path, cut, isDir: e.is_dir } })
  const paste = async (target: Entry | null) => {
    const c = useExplorerClip.getState().clip
    if (!c) return
    // 복사한 폴더 자신에 붙여넣으면 그 옆에 만든다 (VS Code와 같음)
    const dir = target?.path === c.path ? parentOf(c.path) : dirOf(target)
    if (c.isDir && dir.startsWith(c.path + '/')) return toast('폴더를 자기 안으로 옮기거나 복사할 수 없습니다')
    try {
      let dest: string
      if (c.cut) {
        dest = `${dir}/${c.path.split('/').pop()}`
        if (dest !== c.path) {
          await rpc('fs.rename', { from: c.path, to: dest })
          await load(parentOf(c.path))
          movedPaths(c.path, dest)
          await pathMoved(c.path, dest)
        }
        useExplorerClip.setState({ clip: null })
      } else {
        dest = (await rpc<{ path: string }>('fs.copy', { from: c.path, to_dir: dir })).path
      }
      expand(dir)
      await load(dir)
      setSelected(dest)
      if (!c.isDir) await openFile(dest, undefined, { preserveFocus: true })
    } catch (err) {
      toast(err)
    }
  }
  const reveal = (e: Entry | null) => void revealPath(e?.path ?? root).catch(toast)
  const openInTerminal = async (e: Entry | null) => {
    try {
      const s = await rpc<SessionInfo>('session.spawn', { workspace_id: ws.id, cwd: dirOf(e) })
      await useStore.getState().refresh()
      openSessionPanel(s)
    } catch (err) {
      toast(err)
    }
  }
  const findInFolder = (e: Entry | null) => {
    const d = dirOf(e)
    useStore.getState().findInFolder(d === root ? '' : `${globEscape(rel(d))}/**`)
  }
  const copyPath = (e: Entry | null, relative: boolean) => void copyText(relative ? rel(e?.path ?? root) || '.' : e?.path ?? root)

  const menuItems = (e: Entry | null): MenuItem[] => {
    const finder: MenuItem[] = remote ? [] : [{ label: isMac ? 'Finder에 표시' : '탐색기에 표시', keys: keyLabel('⌥⌘R'), run: () => reveal(e) }]
    const pasteItem: MenuItem = { label: '붙여넣기', keys: keyLabel('⌘V'), disabled: !clip, run: () => void paste(e) }
    const paths: MenuItem[] = [
      { label: '경로 복사', keys: keyLabel('⌥⌘C'), run: () => copyPath(e, false) },
      { label: '상대 경로 복사', keys: keyLabel('⌥⇧⌘C'), run: () => copyPath(e, true) },
    ]
    const terminal: MenuItem = { label: '통합 터미널에서 열기', run: () => void openInTerminal(e) }
    const find: MenuItem = { label: '폴더에서 찾기...', keys: '⌥⇧F', run: () => findInFolder(e) }
    const create: MenuItem[] = [
      { label: '새 파일...', run: () => newEntry(e, false) },
      { label: '새 폴더...', run: () => newEntry(e, true) },
    ]
    const edit = (x: Entry): MenuItem[] => [
      { label: '이름 바꾸기...', keys: '↩', run: () => setEditing({ kind: 'rename', entry: x }) },
      { label: '삭제', keys: isMac ? '⌘⌫' : 'Delete', run: () => trashEntry(x) },
    ]
    const cutCopy = (x: Entry): MenuItem[] => [
      { label: '잘라내기', keys: keyLabel('⌘X'), run: () => setClip(x, true) },
      { label: '복사', keys: keyLabel('⌘C'), run: () => setClip(x, false) },
    ]
    if (!e) return [...create, ...finder, terminal, 'sep', find, 'sep', pasteItem, 'sep', ...paths]
    if (e.is_dir) return [...create, ...finder, terminal, 'sep', find, 'sep', ...cutCopy(e), pasteItem, 'sep', ...paths, 'sep', ...edit(e)]
    // 파일 메뉴에는 붙여넣기가 없다 (VS Code: 폴더·빈 곳에서만). ⌘V는 파일이 선택돼 있어도 부모 폴더에 붙인다.
    const compareItems: MenuItem[] = [
      ...(compare && compare !== e.path ? [{ label: '선택 항목과 비교', run: () => void openCompare(compare, e.path).catch(toast) }] : []),
      { label: '비교를 위해 선택', run: () => useExplorerClip.setState({ compare: e.path }) },
    ]
    return [
      { label: '측면에서 열기', keys: '⌃↩', run: () => void openFileToSide(e.path).catch(toast) },
      ...finder,
      terminal,
      'sep',
      ...compareItems,
      'sep',
      ...cutCopy(e),
      'sep',
      ...paths,
      'sep',
      ...edit(e),
    ]
  }

  // 트리에 포커스가 있을 때의 단축키 (VS Code 탐색기와 같음). 한글 입력 상태에서도 되도록 e.code로 본다.
  const onKeyDown = (ev: React.KeyboardEvent) => {
    if (editing || menu || (ev.target as HTMLElement).tagName === 'INPUT' || ev.nativeEvent.isComposing) return
    const e = findEntry(selected)
    const { altKey: alt, shiftKey: shift, code, key } = ev
    // macOS가 아니면 ⌘ 자리에 Ctrl을 쓴다
    const cmd = modKey(ev)
    const ctrl = isMac && ev.ctrlKey
    let run: (() => void) | null = null
    if (key === 'Enter' && !cmd && !alt && !shift && !ctrl) run = e ? () => setEditing({ kind: 'rename', entry: e }) : null
    else if (key === 'Enter' && (isMac ? ctrl && !cmd : cmd)) run = e && !e.is_dir ? () => void openFileToSide(e.path) : null
    else if (isMac ? key === 'Backspace' && cmd : key === 'Delete' && !cmd && !alt && !shift) run = e ? () => trashEntry(e) : null
    else if (cmd && !alt && !shift && code === 'KeyX') run = e ? () => setClip(e, true) : null
    else if (cmd && !alt && !shift && code === 'KeyC') run = e ? () => setClip(e, false) : null
    else if (cmd && !alt && !shift && code === 'KeyV') run = () => void paste(e)
    else if (cmd && alt && code === 'KeyC') run = () => copyPath(e, shift)
    else if (cmd && alt && !shift && code === 'KeyR') run = remote ? null : () => reveal(e)
    else if (alt && shift && !cmd && code === 'KeyF') run = () => findInFolder(e)
    if (!run) return
    ev.preventDefault()
    ev.stopPropagation()
    run()
  }

  const editInput = (initial: string, isDir: boolean, validate: (name: string) => string | null, commit: (name: string) => Promise<void>) => (
    <EditBox
      initial={initial}
      selectStem={!isDir}
      validate={validate}
      onDone={(name, how) => {
        setEditing(null)
        // ↩·Esc로 끝냈을 때만 트리로 포커스를 돌린다 (다른 곳을 눌러 끝냈으면 그곳에 둔다)
        if (how === 'key') focusTree()
        if (name && name !== initial) void commit(name).catch(toast)
      }}
    />
  )

  const newRow = (dir: string, depth: number) =>
    editing?.kind === 'new' && editing.dir === dir ? (
      <div className="tree-row file editing" style={{ paddingLeft: 8 + depth * 12 }}>
        <span className="codicon codicon-blank" />
        <span className={`codicon codicon-${editing.isDir ? 'folder' : 'file'}`} />
        {editInput('', editing.isDir, (name) => nameError(name, children[dir] ?? [], null, true), (name) => commitNew(dir, editing.isDir, name))}
      </div>
    ) : null

  const renderDir = (dir: string, depth: number): React.ReactNode => [
    newRow(dir, depth),
    ...(children[dir] ?? []).map((e) => {
      const isOpen = !!open[e.path]
      const code = git[rel(e.path)]
      const cls = e.is_dir ? (dirHasChange(e.path) ? 'git-modified' : '') : gitClass(code)
      const renaming = editing?.kind === 'rename' && editing.entry.path === e.path
      const isCut = clip?.cut && clip.path === e.path
      return (
        <div key={e.path}>
          <div
            className={`tree-row file ${selected === e.path ? 'selected' : ''} ${e.ignored || isCut ? 'ignored' : ''}`}
            style={{ paddingLeft: 8 + depth * 12 }}
            draggable={!renaming}
            onDragStart={(ev) => {
              // 터미널에 놓으면 전체 경로가 입력된다 (TerminalView)
              ev.dataTransfer.setData(HFC_PATH_MIME, e.path)
              ev.dataTransfer.setData('text/plain', e.path)
              ev.dataTransfer.effectAllowed = 'copy'
            }}
            onClick={() => {
              if (renaming) return
              setSelected(e.path)
              if (e.is_dir) {
                setOpen((o) => ({ ...o, [e.path]: !isOpen }))
                if (!isOpen && !children[e.path]) void load(e.path)
              } else void openFile(e.path, undefined, { preserveFocus: true })
            }}
            onDoubleClick={() => {
              if (!e.is_dir && !renaming) void openFile(e.path)
            }}
            onContextMenu={(ev) => {
              ev.preventDefault()
              ev.stopPropagation()
              setSelected(e.path)
              setMenu({ x: ev.clientX, y: ev.clientY, entry: e })
            }}
            title={e.path}
          >
            <span className={`codicon codicon-${e.is_dir ? (isOpen ? 'chevron-down' : 'chevron-right') : 'blank'}`} />
            <FileIcon name={e.name} isDir={e.is_dir} open={isOpen} />
            {renaming ? (
              editInput(e.name, e.is_dir, (name) => nameError(name, children[parentOf(e.path)] ?? [], e.name, false), (name) => commitRename(e, name))
            ) : (
              <>
                <span className={`tree-label ${cls}`}>{e.name}</span>
                {code && <span className={`git-badge ${cls}`}>{code.replace('??', 'U').slice(-1)}</span>}
              </>
            )}
          </div>
          {e.is_dir && isOpen && renderDir(e.path, depth + 1)}
        </div>
      )
    }),
  ]

  return (
    <div
      className="tree explorer"
      ref={treeRef}
      tabIndex={0}
      onKeyDown={onKeyDown}
      onContextMenu={(ev) => {
        ev.preventDefault()
        setSelected(null)
        setMenu({ x: ev.clientX, y: ev.clientY, entry: null })
      }}
    >
      <div className="tree-row project explorer-head" onContextMenu={(ev) => ev.stopPropagation()}>
        <span className="tree-label">{ws.name}</span>
        <span className="tree-actions always">
          <button title="새 파일" onClick={() => newEntry(findEntry(selected), false)}>
            <span className="codicon codicon-new-file" />
          </button>
          <button title="새 폴더" onClick={() => newEntry(findEntry(selected), true)}>
            <span className="codicon codicon-new-folder" />
          </button>
          <button title="새로 고침" onClick={() => (void load(root), void loadGit())}>
            <span className="codicon codicon-refresh" />
          </button>
          <button title="모두 접기" onClick={() => setOpen({})}>
            <span className="codicon codicon-collapse-all" />
          </button>
        </span>
      </div>
      {renderDir(root, 0)}
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={menuItems(menu.entry)}
          onClose={() => {
            setMenu(null)
            focusTree()
          }}
        />
      )}
    </div>
  )
}

/** 제자리 이름 입력: ↩ 확정, Esc 취소, 포커스를 잃으면 확정 (VS Code와 같음). 이름 바꾸기는 확장자 앞까지 선택한다.
 *  이름이 올바르지 않으면 입력칸 아래에 이유를 보이고 ↩를 막는다 (포커스를 잃으면 취소). */
export function EditBox({
  initial,
  selectStem,
  validate,
  onDone,
}: {
  initial: string
  selectStem: boolean
  validate: (name: string) => string | null
  onDone: (name: string | null, how: 'key' | 'blur') => void
}) {
  const ref = useRef<HTMLInputElement>(null)
  const done = useRef(false)
  const latest = useRef(onDone)
  latest.current = onDone
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    const el = ref.current
    if (el) {
      el.focus()
      const dot = initial.lastIndexOf('.')
      el.setSelectionRange(0, selectStem && dot > 0 ? dot : initial.length)
    }
    // 줄이 사라지면(폴더가 지워지는 등) 편집 상태가 남아 단축키가 막히지 않도록 끝낸다
    return () => {
      if (!done.current) {
        done.current = true
        latest.current(null, 'blur')
      }
    }
  }, [])
  const check = (v: string) => {
    const t = v.trim()
    return t && t !== initial ? validate(t) : null
  }
  const finish = (value: string | null, how: 'key' | 'blur') => {
    if (done.current) return
    const t = value?.trim() || null
    if (t && check(t)) {
      if (how === 'key') return // 오류가 보이는 동안 ↩는 무시
      value = null // 포커스를 잃으면 취소
    }
    done.current = true
    latest.current(value?.trim() || null, how)
  }
  return (
    <span className="tree-edit-wrap">
      <input
        ref={ref}
        className={`tree-edit ${error ? 'invalid' : ''}`}
        defaultValue={initial}
        spellCheck={false}
        onClick={(e) => e.stopPropagation()}
        onChange={(e) => setError(check(e.currentTarget.value))}
        onKeyDown={(e) => {
          e.stopPropagation()
          if (e.nativeEvent.isComposing) return
          if (e.key === 'Enter') finish(e.currentTarget.value, 'key')
          else if (e.key === 'Escape') finish(null, 'key')
        }}
        onBlur={(e) => finish(e.currentTarget.value, 'blur')}
      />
      {error && <span className="tree-edit-error">{error}</span>}
    </span>
  )
}
