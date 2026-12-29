// macOS와 Windows에서 달라지는 것: 주 수정자 키(⌘ / Ctrl)와 단축키 표기
export const isMac = /mac/i.test(navigator.platform)

/** 이 OS에서 ⌘ 자리에 누르는 키가 눌렸는지 (macOS ⌘, 그 밖은 Ctrl) */
export const modKey = (e: { metaKey: boolean; ctrlKey: boolean }) => (isMac ? e.metaKey : e.ctrlKey)

/** '⌘⇧P'처럼 macOS 기호로 쓴 단축키 표기를 이 OS에 맞게 바꾼다 (Windows: 'Ctrl+Shift+P') */
export function keyLabel(mac: string): string {
  if (isMac) return mac
  const mods = new Set<string>()
  let rest = ''
  for (const ch of mac) {
    if (ch === '⌘' || ch === '⌃') mods.add('Ctrl')
    else if (ch === '⇧') mods.add('Shift')
    else if (ch === '⌥') mods.add('Alt')
    else rest += ch
  }
  rest = rest.replace('⏎', 'Enter').replace('⌫', 'Delete')
  return [...['Ctrl', 'Shift', 'Alt'].filter((m) => mods.has(m)), rest].join('+')
}

/** file: URI의 경로를 데몬이 쓰는 꼴로 바꾼다. Windows에서 URI 경로는 '/c:/x'처럼 오는데 데몬은 'C:/x'를 쓴다 */
export const uriPath = (uri: { path: string }) => uri.path.replace(/^\/([a-zA-Z]):/, (_, d: string) => `${d.toUpperCase()}:`)
