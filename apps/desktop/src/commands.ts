// 명령 목록과 VS Code식 전역 단축키
import { invoke } from '@tauri-apps/api/core'
import { open as openDialog } from '@tauri-apps/plugin-dialog'
import { isRemote, newWindow, rpc } from './ipc'
import { activeWorkspace, projectOf, useStore, type QuickItem } from './store'
import { dockApi, openSessionPanel, panelId } from './dock'
import type { SessionInfo } from './proto/SessionInfo'
import { jumpToAttention } from './status'
import { confirmClose, disposeFile, isDirty, openFile, saveFile } from './editors'
import type { IDockviewPanel } from 'dockview-react'
import { submitComments } from './review'
import { toggleVoice } from './voice'
import type { WorkspaceInfo } from './proto/WorkspaceInfo'
import type { OpenResult } from './proto/OpenResult'
import { isMac, keyLabel } from './platform'

export interface Command {
  id: string
  title: string
  keys?: string
  /** 키를 누르고 있어도 한 번만 실행한다 */
  once?: boolean
  run: () => void | Promise<void>
}

const st = () => useStore.getState()

export async function guard(f: () => Promise<void>) {
  try {
    await f()
  } catch (e) {
    st().showToast(String(e))
  }
}

export async function spawnInWorkspace(kind: 'shell' | 'agent', profile?: string, direction?: 'right' | 'below', groupId?: string) {
  const ws = activeWorkspace(st())
  if (!ws) return st().showToast(`먼저 워크스페이스를 여세요 (${keyLabel('⌘O')})`)
  const s = await rpc<SessionInfo>('session.spawn', { workspace_id: ws.id, kind, profile: profile ?? null, cols: 100, rows: 30 })
  await st().refresh()
  openSessionPanel(s, direction, groupId)
}

export function pickAgent(direction?: 'right' | 'below') {
  void guard(async () => {
    const profiles = await rpc<{ name: string; label?: string; command: string[] }[]>('agent.profiles')
    const items: QuickItem[] = [
      ...profiles.map((p) => ({ id: p.name, label: p.label ?? p.name, description: p.command.join(' '), icon: 'hubot' })),
      { id: '__shell', label: 'terminal', description: '로그인 셸', icon: 'terminal' },
    ]
    st().openQuick({
      placeholder: '새 에이전트 — 프로필 선택',
      items,
      onAccept: (item) => {
        if (!item) return
        void guard(() => (item.id === '__shell' ? spawnInWorkspace('shell', undefined, direction) : spawnInWorkspace('agent', item.id, direction)))
      },
    })
  })
}

export function switchWorkspace() {
  const s = st()
  const items: QuickItem[] = s.workspaces.map((w) => {
    const p = s.projects.find((x) => x.id === w.project_id)
    return { id: String(w.id), label: w.name, description: p?.name, detail: w.path, icon: w.kind === 'worktree' ? 'git-branch' : 'folder' }
  })
  s.openQuick({
    placeholder: '워크스페이스로 이동',
    items,
    onAccept: (item) => item && s.setActiveWorkspace(Number(item.id)),
  })
}

export function newWorktree(projectId?: number) {
  const s = st()
  const ws = activeWorkspace(s)
  const pid = projectId ?? ws?.project_id
  if (pid == null) return s.showToast(`먼저 프로젝트를 여세요 (${keyLabel('⌘O')})`)
  s.openQuick({
    placeholder: '새 worktree 워크스페이스 — 브랜치 이름 (예: feat/login)',
    textOnly: true,
    onAccept: (_, text) => {
      const branch = text.trim()
      if (!branch) return
      void guard(async () => {
        const w = await rpc<WorkspaceInfo>('workspace.create', { project_id: pid, branch })
        await st().refresh()
        st().setActiveWorkspace(w.id)
        const { promptTrustIfNeeded } = await import('./components/PortsView')
        await promptTrustIfNeeded(w.id)
      })
    },
  })
}

/** 표시 이름만 바꾼다 (경로·브랜치는 그대로). 빈 이름이나 같은 이름이면 아무것도 하지 않는다 */
export async function renameWorkspace(id: number, name: string) {
  const w = st().workspaces.find((x) => x.id === id)
  const next = name.trim()
  if (!w || !next || next === w.name) return
  await guard(async () => {
    await rpc('workspace.rename', { workspace_id: id, name: next })
    await st().refresh()
  })
}

export function promptRenameWorkspace(ws?: WorkspaceInfo) {
  const s = st()
  const target = ws ?? activeWorkspace(s)
  if (!target) return s.showToast(`먼저 프로젝트를 여세요 (${keyLabel('⌘O')})`)
  s.openQuick({
    placeholder: `'${target.name}' 워크스페이스의 새 이름`,
    textOnly: true,
    value: target.name,
    onAccept: (_, text) => void renameWorkspace(target.id, text),
  })
}

/** 프로젝트(사이드바 맨 위 줄)의 표시 이름만 바꾼다. 폴더·worktree 경로는 그대로 */
export async function renameProject(id: number, name: string) {
  const p = st().projects.find((x) => x.id === id)
  const next = name.trim()
  if (!p || !next || next === p.name) return
  await guard(async () => {
    await rpc('project.rename', { project_id: id, name: next })
    await st().refresh()
  })
}

export function promptRenameProject() {
  const s = st()
  const target = projectOf(s, activeWorkspace(s))
  if (!target) return s.showToast(`먼저 프로젝트를 여세요 (${keyLabel('⌘O')})`)
  s.openQuick({
    placeholder: `'${target.name}' 프로젝트의 새 이름`,
    textOnly: true,
    value: target.name,
    onAccept: (_, text) => void renameProject(target.id, text),
  })
}

/** 프로젝트를 목록에서 지운다 (확인 후). 폴더·파일은 그대로, 그 워크스페이스의 세션·서비스는 끝난다. */
export function removeProject(projectId: number) {
  const s = st()
  const p = s.projects.find((x) => x.id === projectId)
  if (!p) return
  const wsIds = new Set(s.workspaces.filter((w) => w.project_id === p.id).map((w) => w.id))
  const n = s.sessions.filter((x) => x.workspace_id != null && wsIds.has(x.workspace_id) && x.exit_code == null).length
  s.openQuick({
    placeholder: `'${p.name}'을(를) 목록에서 삭제할까요? 폴더와 파일은 지우지 않습니다${n ? ` · 실행 중인 세션 ${n}개가 종료됩니다` : ''}`,
    items: [
      { id: 'yes', label: '목록에서 삭제', description: p.root, icon: 'trash' },
      { id: 'no', label: '취소', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id !== 'yes') return
      void guard(async () => {
        await rpc('project.remove', { project_id: p.id })
        const wasActive = s.activeWorkspaceId != null && wsIds.has(s.activeWorkspaceId)
        await st().refresh()
        if (wasActive) {
          const next = st().workspaces[0]
          st().setActiveWorkspace(next ? next.id : null)
        }
        st().showToast(`'${p.name}'을(를) 목록에서 삭제했습니다`)
      })
    },
  })
}

export function archiveWorkspace(ws?: WorkspaceInfo) {
  const s = st()
  const target = ws ?? activeWorkspace(s)
  if (!target) return
  if (target.kind !== 'worktree') return s.showToast('local 워크스페이스는 아카이브할 수 없습니다')
  s.openQuick({
    placeholder: `'${target.name}' 아카이브 — worktree를 제거합니다`,
    items: [
      { id: 'safe', label: '아카이브', description: '미커밋 변경이 있으면 중단', icon: 'archive' },
      { id: 'force', label: '강제 아카이브', description: '미커밋 변경을 버림', icon: 'warning' },
    ],
    onAccept: (item) => {
      if (!item) return
      void guard(async () => {
        await rpc('workspace.archive', { workspace_id: target.id, force: item.id === 'force' })
        await st().refresh()
        if (st().activeWorkspaceId === target.id) {
          const local = st().workspaces.find((w) => w.project_id === target.project_id)
          st().setActiveWorkspace(local?.id ?? null)
        }
      })
    },
  })
}

export async function openFolder() {
  // 다른 컴퓨터를 보는 중이면 이 컴퓨터의 폴더 창 대신 그 컴퓨터의 경로를 받는다
  if (await isRemote()) {
    return st().openQuick({
      placeholder: '열 폴더의 전체 경로 (이 창이 보고 있는 컴퓨터의 경로, 예: /Users/me/project 또는 C:/work/app)',
      textOnly: true,
      onAccept: (_, text) => void (text.trim() && openFolderPath(text.trim())),
    })
  }
  const dir = await openDialog({ directory: true, multiple: false, title: '폴더 열기' })
  if (typeof dir !== 'string') return
  await openFolderPath(dir)
}

async function openFolderPath(dir: string) {
  await guard(async () => {
    const r = await rpc<OpenResult>('open', { path: dir, target: 'none' })
    await st().refresh()
    st().setActiveWorkspace(r.workspace.id)
  })
}

/** Finder에서 Workspaces 뷰에 끌어다 놓은 폴더들을 워크스페이스로 등록한다. 이미 있는 워크스페이스는 건너뛴다 */
export async function addDroppedFolders() {
  await guard(async () => {
    const dirs = await invoke<string[]>('dragged_folders')
    if (dirs.length === 0) return
    if (await isRemote()) return st().showToast('원격에서는 이 컴퓨터의 폴더를 워크스페이스로 등록할 수 없습니다')
    const known = new Set(st().workspaces.map((w) => w.id))
    let added: number | null = null
    for (const path of dirs) {
      const { workspace } = await rpc<OpenResult>('open', { path, target: 'none' })
      if (known.has(workspace.id)) continue
      known.add(workspace.id)
      added = workspace.id
    }
    if (added == null) return st().showToast('이미 등록된 워크스페이스입니다')
    await st().refresh()
    st().setActiveWorkspace(added)
  })
}

export function closeActivePanel() {
  const p = dockApi()?.activePanel
  if (p) closePanel(p)
}

/** 탭 하나 닫기 (탭 X와 같음) */
export function closePanel(p: IDockviewPanel) {
  const params = p.params as any
  // 파일 탭은 탭 X 버튼처럼 저장 여부를 묻고 모델을 정리한 뒤 닫는다
  if (params?.path) confirmClose(params.path, () => p.api.close())
  else if (params?.sessionId != null) closeSessionTab(params.sessionId)
  else p.api.close()
}

/** 여러 탭 닫기 (기타·오른쪽·모두 닫기). 실행 중인 세션은 탭만 닫고(백그라운드에서 계속) 묻지 않는다.
 *  저장 안 된 파일이 있으면 한 번에 저장/저장 안 함/취소를 묻는다. */
export async function closePanels(ps: IDockviewPanel[]) {
  const dirty: IDockviewPanel[] = []
  let detached = 0
  for (const p of ps) {
    const params = p.params as any
    if (params?.path && isDirty(params.path)) dirty.push(p)
    else if (params?.path) (disposeFile(params.path), p.api.close())
    else if (params?.sessionId != null) {
      const sid = params.sessionId as number
      const info = st().sessions.find((x) => x.id === sid)
      const busy = info && info.exit_code == null ? await rpc<{ busy: boolean }>('session.busy', { session_id: sid }).catch(() => ({ busy: true })) : { busy: false }
      if (busy.busy) (detached++, p.api.close())
      else closeSession(sid)
    } else p.api.close()
  }
  if (detached) st().showToast(`실행 중인 세션 ${detached}개는 탭만 닫았습니다 (백그라운드에서 계속, 왼쪽 목록에서 다시 열기)`)
  if (dirty.length === 0) return
  st().openQuick({
    placeholder: `저장하지 않은 파일 ${dirty.length}개의 변경 내용을 저장할까요?`,
    items: [
      { id: 'save', label: '모두 저장하고 닫기', icon: 'save-all' },
      { id: 'discard', label: '저장 안 함', icon: 'discard' },
      { id: 'cancel', label: '취소 (이 탭들은 남김)', icon: 'close' },
    ],
    onAccept: (item) => {
      for (const p of dirty) {
        const path = (p.params as any).path as string
        if (item?.id === 'discard') (disposeFile(path), p.api.close())
        else if (item?.id === 'save')
          void guard(async () => {
            await saveFile(path)
            if (!isDirty(path)) (disposeFile(path), p.api.close())
          })
      }
    },
  })
}

/** 탭을 오른쪽(좌우)·아래(상하) 새 그룹으로 나눈다. 그 그룹에 탭이 하나뿐이면 옮길 것이 없으므로 그 방향에 새 터미널을 연다 */
export function splitPanel(p: IDockviewPanel, direction: 'right' | 'below') {
  if (p.group.panels.length > 1) p.api.moveTo({ group: p.group, position: direction === 'right' ? 'right' : 'bottom' })
  else {
    p.api.setActive()
    void guard(() => spawnInWorkspace('shell', undefined, direction))
  }
}

/** 터미널·에이전트 탭을 닫는다 = 세션을 끝내고 왼쪽 목록에서도 지운다 (VS Code처럼).
 *  에이전트이거나 셸에서 프로그램이 돌고 있으면 먼저 묻는다 — '탭만 닫기'를 고르면 세션은 백그라운드에서 계속된다. */
export async function closeSessionTab(sid: number) {
  const s = st()
  const info = s.sessions.find((x) => x.id === sid)
  const panel = () => dockApi()?.getPanel(panelId(sid))
  const busy = info && info.exit_code == null ? await rpc<{ busy: boolean; command?: string | null }>('session.busy', { session_id: sid }).catch(() => ({ busy: true, command: null })) : { busy: false, command: null }
  if (!busy.busy) return closeSession(sid)
  const what = info?.kind === 'agent' || info?.status?.agent ? `에이전트 '${info?.status?.agent ?? info?.name}'` : busy.command ? `'${busy.command.slice(0, 60)}'` : '프로그램'
  s.openQuick({
    placeholder: `${what}이(가) 실행 중입니다. 탭을 닫을까요?`,
    items: [
      { id: 'kill', label: '종료하고 닫기', description: '프로세스를 끝내고 목록에서 지웁니다', icon: 'trash' },
      { id: 'detach', label: '탭만 닫기', description: '백그라운드에서 계속 — 왼쪽 목록에서 다시 열 수 있습니다', icon: 'eye-closed' },
      { id: 'no', label: '취소', icon: 'close' },
    ],
    onAccept: (item) => {
      if (item?.id === 'kill') closeSession(sid)
      else if (item?.id === 'detach') panel()?.api.close()
    },
  })
}

export function killActiveSession() {
  const sid = (dockApi()?.activePanel?.params as any)?.sessionId
  if (sid != null) closeSession(sid)
}

/** 세션을 끝내고 목록에서 지운다. 열려 있던 탭도 닫는다. */
export function closeSession(sid: number) {
  void guard(async () => {
    await rpc('session.close', { session_id: sid })
    dockApi()?.getPanel(panelId(sid))?.api.close()
    await st().refresh()
  })
}

export const commands: Command[] = [
  { id: 'workbench.action.showCommands', title: '명령 팔레트', keys: 'cmd+shift+p', run: () => showCommands() },
  { id: 'workbench.action.quickOpen', title: '파일 빠른 열기', keys: 'cmd+p', run: () => quickOpenFile() },
  { id: 'workbench.action.files.save', title: '저장', keys: 'cmd+s', run: () => guard(saveActive) },
  { id: 'workbench.view.explorer', title: 'Explorer 보기', keys: 'cmd+shift+e', run: () => st().setView('explorer') },
  { id: 'workbench.view.search', title: 'Search 보기', keys: 'cmd+shift+f', run: () => st().setView('search') },
  { id: 'workbench.view.scm', title: 'Changes 보기 (리뷰)', keys: 'ctrl+shift+g', run: () => st().setView('changes') },
  { id: 'workbench.view.extensions', title: 'Extensions 보기', keys: 'cmd+shift+x', run: () => st().setView('extensions') },
  { id: 'workbench.action.selectTheme', title: '색 테마 선택 (설치한 확장)', run: () => void import('./extensions').then((m) => m.pickColorTheme()) },
  { id: 'workbench.action.selectIconTheme', title: '파일 아이콘 테마 선택', run: () => void import('./extensions').then((m) => m.pickIconTheme()) },
  { id: 'hfc.remote.add', title: '원격 접속: 다른 컴퓨터 추가 (LAN · Tailscale)', run: () => void import('./hosts').then((m) => m.openRemoteDialog('add')) },
  { id: 'hfc.remote.serve', title: '원격 접속: 이 컴퓨터 열어 주기 (접속 허용 · 연결 코드 · 등록된 기기)', run: () => void import('./hosts').then((m) => m.openRemoteDialog('serve')) },
  { id: 'hfc.review.open', title: '리뷰 열기', keys: 'cmd+shift+r', run: () => st().setView('changes') },
  { id: 'hfc.review.submit', title: '리뷰 코멘트를 에이전트에게 보내기', run: () => submitComments() },
  { id: 'hfc.openFolder', title: '폴더 열기…', keys: 'cmd+o', run: () => openFolder() },
  { id: 'hfc.switchWorkspace', title: '워크스페이스 전환', keys: 'ctrl+r', run: () => switchWorkspace() },
  { id: 'hfc.newWorkspace', title: '새 worktree 워크스페이스', keys: 'cmd+shift+n', run: () => newWorktree() },
  { id: 'hfc.renameProject', title: '프로젝트 이름 바꾸기', run: () => promptRenameProject() },
  { id: 'hfc.renameWorkspace', title: '워크스페이스 이름 바꾸기', run: () => promptRenameWorkspace() },
  { id: 'hfc.archiveWorkspace', title: '워크스페이스 아카이브', run: () => archiveWorkspace() },
  { id: 'hfc.nextAttention', title: '다음 주의 대상으로 이동', keys: 'cmd+shift+j', run: () => guard(jumpToAttention) },
  { id: 'hfc.newAgent', title: '새 에이전트', keys: 'cmd+shift+t', run: () => pickAgent() },
  { id: 'hfc.newAgentRight', title: '새 에이전트 (오른쪽에)', run: () => pickAgent('right') },
  { id: 'hfc.voiceInput', title: '음성으로 입력 (시작/끝)', once: true, run: () => toggleVoice() },
  { id: 'hfc.newTerminal', title: '새 터미널 탭', keys: 'ctrl+shift+`', run: () => guard(() => spawnInWorkspace('shell')) },
  { id: 'workbench.action.splitEditor', title: '편집기 분할 (터미널)', keys: 'cmd+\\', run: () => guard(() => spawnInWorkspace('shell', undefined, 'right')) },
  { id: 'workbench.action.closeActiveEditor', title: '탭 닫기', keys: 'cmd+w', run: () => closeActivePanel() },
  { id: 'editor.action.fontZoomIn', title: '글자 크게', keys: 'cmd+shift+=', run: () => void import('./zoom').then((m) => m.zoomIn()) },
  { id: 'editor.action.fontZoomOut', title: '글자 작게', keys: 'cmd+shift+-', run: () => void import('./zoom').then((m) => m.zoomOut()) },
  { id: 'editor.action.fontZoomReset', title: '글자 크기 기본으로', keys: 'cmd+shift+0', run: () => void import('./zoom').then((m) => m.zoomReset()) },
  { id: 'hfc.killSession', title: '현재 세션 종료', run: () => killActiveSession() },
  { id: 'workbench.action.toggleSidebarVisibility', title: '사이드바 토글', keys: 'cmd+b', run: () => st().toggleSidebar() },
  { id: 'workbench.action.togglePanel', title: '하단 패널 토글', keys: 'cmd+j', run: () => st().togglePanel() },
  { id: 'workbench.action.terminal.toggleTerminal', title: '터미널 토글', keys: 'ctrl+`', run: () => st().togglePanel() },
  { id: 'workbench.view.workspaces', title: 'Workspaces 보기', keys: 'cmd+shift+w', run: () => st().setView('workspaces') },
  { id: 'workbench.action.newWindow', title: '새 창', run: () => newWindow(st().activeWorkspaceId ?? undefined) },
  {
    id: 'workbench.action.selectTheme.import',
    title: '색 테마 가져오기 (VS Code 테마 JSON)…',
    run: () =>
      guard(async () => {
        const f = await openDialog({ multiple: false, title: 'VS Code 색 테마 JSON', filters: [{ name: 'Theme', extensions: ['json', 'jsonc'] }] })
        if (typeof f !== 'string') return
        const r = await rpc<{ content: string | null }>('fs.read', { path: f })
        const { importTheme } = await import('./theme')
        st().showToast(`테마 적용: ${await importTheme(r.content ?? '{}')}`)
      }),
  },
  { id: 'workbench.action.selectTheme.reset', title: '기본 테마로 되돌리기', run: () => guard(async () => (await import('./theme')).clearSavedTheme()) },
  {
    id: 'hfc.schedule.add',
    title: '새 스케줄 (cron마다 새 에이전트)…',
    run: () => {
      const ws = activeWorkspace(st())
      st().openQuick({
        placeholder: 'cron 식 (예: 0 9 * * 1-5 → 평일 9시, */30 * * * * → 30분마다)',
        textOnly: true,
        onAccept: (_, cron) => {
          if (!cron.trim()) return
          st().openQuick({
            placeholder: '프로필:프롬프트 (예: claude:어제 실패한 테스트를 고쳐 줘)',
            textOnly: true,
            onAccept: (_, t) => {
              const i = t.indexOf(':')
              if (i < 1) return st().showToast('형식: 프로필:프롬프트')
              void guard(async () => {
                const r = await rpc<{ next_run_text: string }>('schedule.add', { kind: 'schedule', cron: cron.trim(), profile: t.slice(0, i).trim(), prompt: t.slice(i + 1).trim(), workspace_id: ws?.id ?? null })
                st().showToast(`스케줄 추가 — 다음 ${r.next_run_text}`)
              })
            },
          })
        },
      })
    },
  },
  {
    id: 'hfc.heartbeat.add',
    title: '새 하트비트 (현재 에이전트에 주기적으로 다시 지시)…',
    run: () => {
      const sid = (dockApi()?.activePanel?.params as any)?.sessionId
      if (sid == null) return st().showToast('에이전트 탭을 먼저 선택하세요')
      st().openQuick({
        placeholder: 'cron 식 (예: */10 * * * *)',
        textOnly: true,
        onAccept: (_, cron) =>
          cron.trim() &&
          st().openQuick({
            placeholder: '보낼 프롬프트 (예: PR 상태와 CI를 확인하고 실패하면 고쳐 줘)',
            textOnly: true,
            onAccept: (_, prompt) =>
              void guard(async () => {
                const r = await rpc<{ next_run_text: string }>('schedule.add', { kind: 'heartbeat', cron: cron.trim(), prompt, session_id: sid })
                st().showToast(`하트비트 추가 — 다음 ${r.next_run_text}`)
              }),
          }),
      })
    },
  },
  {
    id: 'hfc.installCli',
    title: "셸 명령 설치: PATH에 'hfc' 설치",
    run: () => guard(async () => st().showToast(`설치됨: ${await invoke<string>('install_cli')}`)),
  },
]

for (let i = 1; i <= 9; i++) {
  commands.push({
    id: `workbench.action.focusGroup${i}`,
    title: `편집기 그룹 ${i}로 이동`,
    keys: `cmd+${i}`,
    run: () => dockApi()?.groups[i - 1]?.activePanel?.api.setActive(),
  })
}

export function quickOpenFile() {
  const ws = activeWorkspace(st())
  if (!ws) return switchWorkspace()
  st().openQuick({
    placeholder: '파일 이름으로 찾기 (워크스페이스 전환은 ⌃R)',
    onQuery: async (q) => {
      const files = await rpc<string[]>('files.find', { root: ws.path, query: q, limit: 60 })
      return files.map((f) => ({ id: f, label: f.split('/').pop()!, description: f.includes('/') ? f.slice(0, f.lastIndexOf('/')) : '', icon: 'file' }))
    },
    onAccept: (item) => item && void openFile(`${ws.path}/${item.id}`),
  })
}

async function saveActive() {
  const p = dockApi()?.activePanel
  const params = p?.params as any
  const path = params?.path ?? (params?.reviewPath ? `${params.root}/${params.reviewPath}` : null)
  if (path) await saveFile(path)
}

export function showCommands() {
  st().openQuick({
    placeholder: '명령 입력',
    items: commands.map((c) => ({ id: c.id, label: c.title, description: c.keys ? prettyKeys(c.keys) : undefined })),
    onAccept: (item) => {
      const c = commands.find((x) => x.id === item?.id)
      if (c) void c.run()
    },
  })
}

export function prettyKeys(k: string) {
  return k
    .split('+')
    .map((p) => (isMac ? { cmd: '⌘', shift: '⇧', ctrl: '⌃', alt: '⌥' } : { cmd: 'Ctrl', shift: 'Shift', ctrl: 'Ctrl', alt: 'Alt' })[p] ?? p.toUpperCase())
    .join(isMac ? '' : '+')
}

export function keyString(e: KeyboardEvent): string {
  const parts: string[] = []
  if (e.metaKey) parts.push('cmd')
  if (e.ctrlKey) parts.push('ctrl')
  if (e.altKey) parts.push('alt')
  if (e.shiftKey) parts.push('shift')
  let k = e.key.toLowerCase()
  // shift로 바뀐 기호를 원래 키로 되돌린다 (⌃⇧` 등)
  if (e.code === 'Backquote') k = '`'
  else if (e.code === 'Backslash') k = '\\'
  else if (e.code === 'Space') k = 'space'
  // ⌘⇧= 는 e.key가 '+', ⌘⇧- 는 '_'가 되므로 물리 키로 맞춘다
  else if (e.code === 'Equal' || e.code === 'NumpadAdd') k = '='
  else if (e.code === 'Minus' || e.code === 'NumpadSubtract') k = '-'
  else if (/^Digit\d$/.test(e.code)) k = e.code.slice(5)
  else if (/^Key[A-Z]$/.test(e.code)) k = e.code.slice(3).toLowerCase()
  parts.push(k)
  return parts.join('+')
}

/** 수정자 순서를 맞춘다 (VS Code 키 문자열과 비교하기 위해) */
export function normalizeKeys(k: string) {
  const order = ['ctrl', 'shift', 'alt', 'cmd']
  const parts = k.toLowerCase().replace('meta', 'cmd').split('+')
  const key = parts.pop()!
  const mods = parts.sort((a, b) => order.indexOf(a) - order.indexOf(b))
  return [...mods, key].join('+')
}

/** 단축키 정의를 이 OS의 키로: macOS가 아니면 ⌘ 자리에 Ctrl을 쓴다 (VS Code와 같음) */
const bindKey = (k: string) => normalizeKeys(isMac ? k : normalizeKeys(k).replace(/(^|\+)cmd(?=\+)/, '$1ctrl'))

/** Windows: 터미널 안에서 Ctrl+글자는 셸·에이전트가 쓴다 (Ctrl+C, Ctrl+R, Ctrl+P …). 앱 단축키는 Ctrl+Shift+… 와 명령 팔레트로 */
const terminalOwns = (e: KeyboardEvent) =>
  !isMac && e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && /^(Key[A-Z]|Backslash)$/.test(e.code) && e.target instanceof Element && !!e.target.closest('.xterm')

let keymap = new Map<string, Command>()
function rebuildKeymap(user: { key: string; command: string }[] = []) {
  const m = new Map<string, Command>()
  for (const c of commands) if (c.keys) m.set(bindKey(c.keys), c)
  for (const b of user) {
    if (!b.key || !b.command) continue
    const k = bindKey(b.key)
    if (b.command.startsWith('-')) {
      if (m.get(k)?.id === b.command.slice(1)) m.delete(k)
      continue
    }
    const c = commands.find((x) => x.id === b.command)
    if (c) m.set(k, c)
  }
  keymap = m
}

/** ~/.hfc/keybindings.json (VS Code 형식: [{ "key": "cmd+k", "command": "..." }], "-명령"은 기본 키 제거) */
export async function loadUserKeybindings() {
  try {
    const p = await rpc<{ keybindings: string }>('config.paths')
    const r = await rpc<{ content: string | null }>('fs.read', { path: p.keybindings })
    // 주석·끝 쉼표를 허용한다 (VS Code와 같은 JSONC)
    const text = (r.content ?? '[]').replace(/^\s*\/\/.*$/gm, '').replace(/,(\s*[\]}])/g, '$1')
    rebuildKeymap(JSON.parse(text))
  } catch {
    rebuildKeymap()
  }
}

const byKey = () => {
  if (keymap.size === 0) rebuildKeymap()
  return keymap
}

/** 전역 단축키면 true (터미널이 키를 PTY로 보내기 전에 가로챈다). */
export function isGlobalKey(e: KeyboardEvent) {
  if (e.isComposing || terminalOwns(e)) return false
  return byKey().has(normalizeKeys(keyString(e)))
}

export function installKeybindings() {
  const handler = (e: KeyboardEvent) => {
    if (e.isComposing || st().quick || terminalOwns(e)) return
    const c = byKey().get(normalizeKeys(keyString(e)))
    if (c) {
      e.preventDefault()
      e.stopPropagation()
      if (!(c.once && e.repeat)) void c.run()
    }
  }
  window.addEventListener('keydown', handler, true)
  return () => window.removeEventListener('keydown', handler, true)
}

export function workspaceLabel(ws: WorkspaceInfo | null) {
  if (!ws) return 'HubInFlowCode'
  const p = projectOf(st(), ws)
  return p ? `${p.name} ▸ ${ws.name}` : ws.name
}
