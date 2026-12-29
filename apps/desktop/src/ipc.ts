// Tauri 백엔드 호출 래퍼: 데몬 RPC, PTY 채널, 이벤트 구독 (창마다 보고 있는 컴퓨터 하나 — URL의 host)
import { Channel, invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { OpenWorkspaceEvent } from './proto/OpenWorkspaceEvent'

/** 이 창이 보고 있는 컴퓨터: 'local'(이 컴퓨터) 또는 연결한 컴퓨터의 key. 바꾸면 창을 다시 불러온다 */
export const HOST = new URLSearchParams(window.location.search).get('host') || 'local'

export interface RpcMessage {
  jsonrpc: string
  id?: number
  method?: string
  params?: any
  result?: any
  error?: { code: number; message: string }
  /** 어느 컴퓨터의 데몬이 보낸 알림인지 */
  host?: string
}

export function rpc<T = any>(method: string, params: any = {}): Promise<T> {
  return invoke<T>('rpc', { host: HOST, method, params })
}

/** 다른 컴퓨터의 데몬에 직접 묻는다 (컴퓨터 목록·타이틀 바의 워크스페이스 목록) */
export function rpcOn<T = any>(host: string, method: string, params: any = {}): Promise<T> {
  return invoke<T>('rpc', { host, method, params })
}

function toBytes(m: unknown): Uint8Array {
  if (m instanceof ArrayBuffer) return new Uint8Array(m)
  if (m instanceof Uint8Array) return m
  if (Array.isArray(m)) return new Uint8Array(m as number[])
  return new Uint8Array()
}

/** 세션 PTY 출력을 구독한다. 첫 데이터는 화면 스냅샷이다. */
export async function ptyAttach(sessionId: number, cols: number, rows: number, onData: (d: Uint8Array) => void): Promise<number> {
  const ch = new Channel<ArrayBuffer>()
  ch.onmessage = (m) => onData(toBytes(m))
  return invoke<number>('pty_attach', { host: HOST, sessionId, cols, rows, onData: ch })
}

export function ptyDetach(sessionId: number, subId: number): Promise<void> {
  return invoke('pty_detach', { host: HOST, sessionId, subId })
}

/** 자가 테스트용 관찰 지점: 터미널이 PTY로 보내는 입력 */
export const ptyTap: { fn?: (sessionId: number, data: string) => void } = {}

export function ptyInput(sessionId: number, data: string): Promise<void> {
  ptyTap.fn?.(sessionId, data)
  return invoke('pty_input', { host: HOST, sessionId, data })
}

export function ptyInputBinary(sessionId: number, data: string): Promise<void> {
  return invoke('pty_input_binary', { host: HOST, sessionId, data })
}

export function frontendReady(): Promise<OpenWorkspaceEvent[]> {
  return invoke('frontend_ready')
}

let remote: Promise<boolean> | null = null
/** 다른 컴퓨터의 데몬을 보고 있는지 — 경로가 이 컴퓨터의 것이 아니다 (한 번만 묻는다) */
export function isRemote(): Promise<boolean> {
  return (remote ??= HOST !== 'local' ? Promise.resolve(true) : invoke<boolean>('is_remote').catch(() => false))
}

/** Finder에서 보기 */
export function revealPath(path: string): Promise<void> {
  return invoke('reveal_path', { path })
}

/** 클립보드에 글 복사 (WebKit 클립보드 API가 막히면 execCommand로) */
export async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text)
  } catch {
    const ta = document.createElement('textarea')
    ta.value = text
    document.body.appendChild(ta)
    ta.select()
    document.execCommand('copy')
    ta.remove()
  }
}

export function newWindow(workspaceId?: number, host: string = HOST): Promise<void> {
  return invoke('new_window', { workspaceId: workspaceId ?? null, host })
}

/** 이 창이 보고 있는 컴퓨터의 데몬 알림 */
export function onDaemonEvent(cb: (m: RpcMessage) => void): Promise<UnlistenFn> {
  return listen<RpcMessage>('hfc-event', (e) => {
    if ((e.payload.host ?? 'local') === HOST) cb(e.payload)
  })
}

/** 모든 컴퓨터의 데몬 알림 (다른 컴퓨터의 입력 대기 수를 세는 데) */
export function onAnyDaemonEvent(cb: (m: RpcMessage) => void): Promise<UnlistenFn> {
  return listen<RpcMessage>('hfc-event', (e) => cb(e.payload))
}

export type HostState = 'idle' | 'connected' | 'reconnecting' | 'error'

export interface HostInfo {
  key: string
  name: string
  addr: string
  state: HostState
  error: string | null
  /** 이 컴퓨터 */
  local: boolean
}

export function hostsList(): Promise<HostInfo[]> {
  return invoke<HostInfo[]>('hosts_list')
}

export function hostAdd(addr: string, code: string): Promise<{ key: string; name: string; addr: string }> {
  return invoke('host_add', { addr, code })
}

export function hostRemove(key: string): Promise<void> {
  return invoke('host_remove', { key })
}

/** 연결 상태가 바뀐 컴퓨터 (state 'removed'는 목록에서 지움) */
export function onHostChange(cb: (h: { key: string; state: HostState | 'removed'; error: string | null }) => void): Promise<UnlistenFn> {
  return listen<{ key: string; state: HostState | 'removed'; error: string | null }>('hfc-host', (e) => cb(e.payload))
}

export function onOpen(cb: (e: OpenWorkspaceEvent) => void): Promise<UnlistenFn> {
  return listen<OpenWorkspaceEvent>('hfc-open', (e) => cb(e.payload))
}
