# 07. VS Code 대체 — 기능 대응과 열기 흐름

> 2026-12-10 결정: hfc의 목적은 **VS Code를 대체하는 ADE**다. Finder에서 "hfc에서 열기"를 누르면 워크스페이스가 바로 뜬다. 주 화면은 Tauri GUI([08](08-gui.md)), 보조 화면은 Herdr식 TUI([05](05-tui.md))다.

## 1. 기능 대응표

| VS Code | hfc GUI | hfc TUI | 마일스톤 |
|---|---|---|---|
| `code .` | `hfc open .` → GUI 창 | `hfc open . --tui` | M2 |
| Finder에서 열기 | Finder 빠른 동작 "hfc에서 열기", Dock 아이콘에 폴더 끌어 놓기 | 설정으로 TUI를 대상으로 지정 가능 | M2 |
| 탐색기 | Explorer 뷰 | (후순위) | M4 |
| 빠른 열기 `⌘P` | 같음 | prefix + `p` (후순위) | M4 |
| 전체 검색 `⌘⇧F` | Search 뷰 | (후순위) | M4 |
| 편집기 | **Monaco** | 터미널 에디터 pane (§5) | M4 |
| 언어 기능 (LSP) | 데몬 중계 + `monaco-languageclient` | 터미널 에디터에 위임 | M5 |
| 소스 제어 | Changes 뷰 + 리뷰 | 리뷰 모드 (후순위) | M6 |
| 통합 터미널 | xterm.js 탭·하단 패널 | 기본 기능 | M1–M2 |
| AI 채팅 | 에이전트 탭 (PTY) | 에이전트 pane | M1–M3 |
| 포트 | Ports & Services 뷰 | 상태 줄 | M7 |
| 설정·키 설정 | `config.toml`, VS Code 형식 `keybindings.json` | `config.toml` | M2~ |
| 확장 | 스파이크로 검증 중 — Open VSX + VS Code 확장 호스트 (2026-12-11) | — | 미정 |
| 디버거, 노트북 | 범위 밖 | — | — |

파일 탐색·검색은 데몬이 맡는다 (`ignore`, `grep-searcher`, `nucleo`). GUI와 TUI가 같은 결과를 쓰고, 원격이 되어도 그대로 동작한다.

## 2. `hfc open` — `code .`에 대응

```bash
hfc open [PATH[:LINE]] [--new BRANCH] [--agent PROFILE] [--tui] [--new-window]
```

1. `PATH`(기본 현재 디렉터리)의 git 루트를 찾는다. git이 아니면 **폴더 프로젝트**로 등록한다 (worktree·리뷰 기능만 빠진다).
2. 처음 보는 레포면 프로젝트로 등록한다.
3. 워크스페이스를 고른다.
   - `PATH`가 hfc worktree 안이면 그 워크스페이스.
   - 아니면 그 레포의 `local` 워크스페이스 (없으면 만든다).
   - `--new BRANCH`면 worktree 워크스페이스를 새로 만든다.
4. 화면을 띄운다 (§3).
5. `PATH`가 파일이면 편집기에서 연다 (`hfc open src/main.rs:42`). `--agent`가 있으면 에이전트 탭도 연다.

## 3. 창 라우팅

설정 `[os] open_target = "gui" | "tui"` (기본 `gui`).

### GUI 대상

| 상황 | 동작 |
|---|---|
| 앱이 실행 중 | 데몬이 앱에 `ui.open_workspace` 이벤트를 보낸다. 그 워크스페이스를 보고 있는 창이 있으면 앞으로, 없으면 가장 최근 창을 전환한다 (`--new-window`면 새 창) |
| 앱이 꺼져 있음 | `open -a HubInFlowCode --args open <PATH>` 로 앱을 실행. 앱은 시작하면서 인자를 처리한다 |

- 앱 단일 인스턴스 플러그인이 중복 실행을 막고 인자를 기존 인스턴스로 넘긴다.
- Dock 아이콘에 폴더를 끌어 놓거나 "다음으로 열기"로 들어오는 macOS 열기 이벤트(`RunEvent::Opened`)도 같은 경로로 처리한다.
- URL 스킴 `hfc://open?path=...`(딥링크 플러그인)은 후순위로 둔다.

### TUI 대상

| 상황 | 동작 |
|---|---|
| 붙어 있는 TUI가 있음 | 데몬이 그 클라이언트에 `ui.focus_workspace`를 보내고 터미널 앱을 앞으로 가져온다 |
| 없음 | 설정된 터미널 앱으로 새 창을 열어 `hfc attach --workspace <id>` |

```toml
[os]
open_target = "gui"
terminal = "ghostty"     # TUI 대상일 때: ghostty | iterm2 | terminal | wezterm | kitty
```

## 4. macOS Finder 통합

```bash
hfc integrate finder            # 설치
hfc integrate finder --remove   # 제거
```

| 구성 | 위치 | 동작 |
|---|---|---|
| **빠른 동작 "hfc에서 열기"** | `~/Library/Services/hfc에서 열기.workflow` | Finder에서 폴더·파일 우클릭 → 빠른 동작(또는 서비스) → `hfc open "$@"` |
| Dock / "다음으로 열기" | 앱 번들 `Info.plist`의 문서 타입 선언 | 폴더를 Dock 아이콘에 끌어 놓기 |

- 워크플로는 Automator "셸 스크립트 실행" 동작 하나짜리 번들이다. hfc가 번들 파일을 직접 생성하고 `/System/Library/CoreServices/pbs -update`로 서비스 목록을 갱신한다 (스파이크로 검증).
- 워크플로 안의 명령은 `hfc`의 **절대 경로**를 쓴다 (Finder에서는 셸 PATH가 로드되지 않음). 앱 번들 안에 `hfc` CLI를 포함하고, 앱 첫 실행 때 "셸 명령 설치"(`/usr/local/bin/hfc` 심볼릭 링크)를 제안한다 — VS Code의 "Install 'code' command in PATH"와 같은 방식.
- 사용자 파일만 만들고 시스템 설정은 바꾸지 않는다. `--remove`로 흔적 없이 지운다.
- 키보드 단축키는 시스템 설정 → 키보드 → 단축키 → 서비스에서 사용자가 직접 지정한다 (안내만 출력).
- Linux: Nautilus 스크립트와 `.desktop` 파일 (후순위).

## 5. TUI의 편집기 — 터미널 에디터 pane (후순위)

TUI에서는 Monaco를 쓸 수 없으므로 터미널 에디터를 PTY pane으로 내장한다. TUI는 보조 화면이라 GUI의 M4~M6 이후에 만든다.

| 에디터 | 실행 중 인스턴스에 파일 열기 | 비고 |
|---|---|---|
| micro (기본 제안) | 키 주입 또는 새 pane | 비모달, VS Code와 비슷한 키 |
| Helix | `Esc` → `:open <path>` → `:goto <line>` 키 주입 | LSP 내장 |
| Neovim | `--listen` / `--server --remote` | 원격 API 정식 지원 |
| 기타 `$EDITOR` | 파일마다 새 pane | 최소 지원 |

에이전트가 파일을 고치면 어댑터가 에디터에 다시 읽기 명령을 보낸다 (Helix `:reload-all`, Neovim `:checktime`).
