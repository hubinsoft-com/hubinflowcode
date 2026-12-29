// 파일·폴더 아이콘: 고른 파일 아이콘 테마(확장)가 있으면 그 그림, 없거나 못 찾으면 기본 codicon
import { iconPathFor, requestIcon, useIcons } from '../extensions'

export function FileIcon({ name, isDir = false, open = false, fallback }: { name: string; isDir?: boolean; open?: boolean; fallback?: string }) {
  const theme = useIcons((s) => s.theme)
  const path = theme ? iconPathFor(theme, name, isDir, open) : null
  const url = useIcons((s) => (path ? s.urls[path] : undefined))
  if (path && url === undefined) requestIcon(path)
  if (url) return <img className="file-icon" src={url} alt="" draggable={false} />
  return <span className={`codicon codicon-${fallback ?? (isDir ? 'folder' : 'file')}`} />
}
