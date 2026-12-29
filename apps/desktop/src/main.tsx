// 웹뷰 진입점
import { createRoot } from 'react-dom/client'
import '@vscode/codicons/dist/codicon.css'
import 'dockview-react/dist/styles/dockview.css'
import './styles.css'
import { invoke } from '@tauri-apps/api/core'
import { App } from './App'
import { isMac } from './platform'

// 웹뷰 오류를 앱 로그로 보낸다 (디버깅용)
const report = (level: string, message: string) => void invoke('frontend_log', { level, message }).catch(() => {})
window.addEventListener('error', (e) => report('error', `${e.message} @ ${e.filename}:${e.lineno}\n${e.error?.stack ?? ''}`))
window.addEventListener('unhandledrejection', (e) => report('rejection', String(e.reason?.stack ?? e.reason)))

void invoke<string | null>('selftest_target').then((t) => {
  if (t) void import('./selftest').then((m) => m.runSelftest(t))
})
// macOS가 아니면 제목 표시줄에 신호등 버튼 자리를 비우지 않는다
if (!isMac) document.documentElement.classList.add('os-other')
createRoot(document.getElementById('root')!).render(<App />)
