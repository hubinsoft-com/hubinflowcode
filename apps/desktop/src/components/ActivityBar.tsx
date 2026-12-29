// 활동 바: 사이드바 뷰 전환 (VS Code 왼쪽 아이콘 줄)
import { useStore, type ViewId } from '../store'
import { keyLabel } from '../platform'

const items: { id: ViewId; icon: string; title: string }[] = [
  { id: 'workspaces', icon: 'hubot', title: `Workspaces (${keyLabel('⌘⇧W')})` },
  { id: 'explorer', icon: 'files', title: 'Explorer' },
  { id: 'search', icon: 'search', title: 'Search' },
  { id: 'changes', icon: 'source-control', title: 'Changes' },
  { id: 'ports', icon: 'plug', title: 'Ports & Services' },
  { id: 'extensions', icon: 'extensions', title: `Extensions (${keyLabel('⌘⇧X')})` },
]

export function ActivityBar() {
  const view = useStore((s) => s.activeView)
  const visible = useStore((s) => s.sidebarVisible)
  const setView = useStore((s) => s.setView)
  return (
    <div className="activitybar">
      {items.map((it) => (
        <button
          key={it.id}
          className={`activity-item ${visible && view === it.id ? 'active' : ''}`}
          title={it.title}
          onClick={() => setView(it.id)}
        >
          <span className={`codicon codicon-${it.icon}`} />
        </button>
      ))}
    </div>
  )
}
