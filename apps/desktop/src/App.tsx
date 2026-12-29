// 워크벤치 루트: 초기화(데몬 연결·열기 요청), 이벤트 구독, VS Code식 레이아웃 조립
import { useEffect } from 'react'
import { HOST, frontendReady, onDaemonEvent, onOpen } from './ipc'
import { rememberWorkspace, startHosts, switchHost, takeSwitchTarget } from './hosts'
import { activeWorkspace, useStore } from './store'
import { installKeybindings, loadUserKeybindings } from './commands'
import { loadSavedTheme } from './theme'
import { dockApi, panelId, switchLayout, whenLayoutLoaded } from './dock'
import { TitleBar } from './components/TitleBar'
import { ActivityBar } from './components/ActivityBar'
import { SideBar } from './components/SideBar'
import { EditorArea } from './components/EditorArea'
import { BottomPanel } from './components/BottomPanel'
import { StatusBar } from './components/StatusBar'
import { QuickInput } from './components/QuickInput'
import { RemoteDialog } from './components/RemoteDialog'
import { VoiceOverlay } from './voice'
import type { OpenWorkspaceEvent } from './proto/OpenWorkspaceEvent'
import { onFsChanged, openFile } from './editors'
import { installEditorOpener } from './monaco'

installEditorOpener((path, line, col) => void openFile(path, { line, col }))
import { rpc } from './ipc'
import { notifyFilesChanged } from './lsp'
import { isMac, keyLabel } from './platform'

const params = new URLSearchParams(window.location.search)
const initialWorkspace = params.get('workspace') ? Number(params.get('workspace')) : null
const isMainWindow = initialWorkspace == null

function applyOpen(ev: OpenWorkspaceEvent) {
  // 열기 요청은 이 컴퓨터의 데몬에서 온다 — 다른 컴퓨터를 보는 중이면 이 컴퓨터로 돌아와 연다
  if (HOST !== 'local') {
    if (isMainWindow) void switchHost('local', ev.workspace_id)
    return
  }
  const s = useStore.getState()
  // 보조 창은 자기 워크스페이스에 대한 요청만 받는다. 메인 창은 전환한다.
  if (!isMainWindow && ev.workspace_id !== s.activeWorkspaceId) return
  void s.refresh().then(() => {
    const st = useStore.getState()
    st.setActiveWorkspace(ev.workspace_id)
    const ws = st.workspaces.find((w) => w.id === ev.workspace_id)
    if (ws && ev.file) {
      // 레이아웃 전환이 끝난 뒤 파일을 연다
      void whenLayoutLoaded(ws.id).then(() => openFile(`${ws.path}/${ev.file}`, ev.line ? { line: ev.line } : undefined))
    }
  })
}

export function App() {
  const sidebarVisible = useStore((s) => s.sidebarVisible)
  const panelVisible = useStore((s) => s.panelVisible)
  const toast = useStore((s) => s.toast)
  const ws = useStore(activeWorkspace)
  const disconnected = useStore((s) => s.disconnected)

  useEffect(() => {
    const off = installKeybindings()
    let refreshTimer: number | undefined
    const unEvent = onDaemonEvent((m) => {
      if (m.method === 'fs.changed') {
        onFsChanged(m.params.paths)
        notifyFilesChanged(m.params.paths)
        return
      }
      if (m.method === 'session.updated' && m.params?.removed) dockApi()?.getPanel(panelId(m.params.session_id))?.api.close()
      // 다른 창·CLI에서 확장을 설치·제거한 경우
      if (m.method === 'ext.updated') void import('./extensions').then((x) => x.useExt.getState().refresh())
      window.clearTimeout(refreshTimer)
      refreshTimer = window.setTimeout(() => void useStore.getState().refresh(), 80)
    })
    const unOpen = onOpen(applyOpen)
    startHosts()
    void (async () => {
      const pending = await frontendReady()
      await loadUserKeybindings()
      await loadSavedTheme()
      // 설치한 확장: 스니펫 등록·아이콘 테마 불러오기
      void import('./extensions').then((m) => m.useExt.getState().refresh())
      await useStore.getState().refresh()
      const s = useStore.getState()
      const switched = takeSwitchTarget()
      if (initialWorkspace != null) s.setActiveWorkspace(initialWorkspace)
      else if (switched != null && s.workspaces.some((w) => w.id === switched)) s.setActiveWorkspace(switched)
      else if (s.activeWorkspaceId == null && s.workspaces.length > 0) s.setActiveWorkspace(s.workspaces[0].id)
      pending.forEach(applyOpen)
    })().catch((e) => {
      if (HOST !== 'local') useStore.getState().setDisconnected(String(e).replace(/^Error: /, ''))
      else useStore.getState().showToast(`hfcd 연결 실패: ${e}`)
    })
    return () => {
      off()
      void unEvent.then((f) => f())
      void unOpen.then((f) => f())
    }
  }, [])

  useEffect(() => {
    document.title = ws ? `${ws.name} — HubInFlowCode` : 'HubInFlowCode'
    rememberWorkspace(ws?.id ?? null)
    void switchLayout(ws)
    if (ws) void rpc('fs.watch', { root: ws.path }).catch(() => {})
  }, [ws?.id])

  return (
    <div className="workbench">
      <TitleBar />
      <div className="workbench-body">
        <ActivityBar />
        {sidebarVisible && <SideBar />}
        <div className="main-column">
          {disconnected && (
            <div className="host-banner">
              <span className="codicon codicon-debug-disconnect" /> {disconnected}
              <button onClick={() => void switchHost('local')}>이 컴퓨터로 돌아가기</button>
            </div>
          )}
          <div className="editor-area">
            <EditorArea />
            {!ws && <Welcome />}
          </div>
          {panelVisible && <BottomPanel />}
        </div>
      </div>
      <StatusBar />
      <QuickInput />
      <RemoteDialog />
      <VoiceOverlay />
      {toast && <div className="toast">{toast}</div>}
    </div>
  )
}

function Welcome() {
  return (
    <div className="welcome">
      <h1>HubInFlowCode</h1>
      <p>폴더를 열어 시작하세요.</p>
      <ul>
        <li><kbd>{keyLabel('⌘O')}</kbd> 폴더 열기</li>
        <li><kbd>{keyLabel('⌘⇧P')}</kbd> 명령 팔레트</li>
        <li>터미널에서 <code>hfc open .</code>{isMac && <> 또는 Finder 우클릭 → 빠른 동작 → <b>hfc에서 열기</b></>}</li>
      </ul>
    </div>
  )
}
