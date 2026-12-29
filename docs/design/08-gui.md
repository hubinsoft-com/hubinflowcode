# 08. GUI 워크벤치 (Tauri)

> 2026-12-10 결정: 데스크톱 화면은 **Tauri + Monaco**다. 겉모습과 조작은 VS Code를, 에이전트 다루는 방식은 Herdr를 따른다. 같은 데몬에 TUI도 붙는다 ([05-tui](05-tui.md)).

## 1. "VS Code + Herdr"를 어떻게 합치나

| VS Code에서 | Herdr에서 |
|---|---|
| 활동 바 · 사이드바 · 편집기 그룹 · 하단 패널 · 상태 표시줄 구조 | **모든 워크스페이스의 에이전트 상태를 한 사이드바에** (`▲ blocked`, `◆ done` …) |
| Monaco 편집기, diff 편집기, 탭, 분할 | **터미널이 1급 시민** — 에이전트·셸 탭을 편집기 탭과 똑같이 분할·배치 |
| 명령 팔레트, 빠른 열기, 기본 단축키 | **"다음 주의 대상" 점프** 키 하나, 주의 상태의 계층 전파 |
| 탐색기 · 검색 · 소스 제어 뷰 | **detach** — 창을 닫아도 에이전트는 데몬에서 계속 실행 |
| 설정·테마 | 키보드만으로 pane 이동·분할 |

## 2. 화면 구성

```
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ ● ● ●   myapp ▸ feat-login ▾ (feat/login)     [ 🔍 파일·명령 검색  ⌘P ]        🔔 ▲2 ◆1  │ 타이틀 바
├──┬──────────────────────┬──────────────────────────────────┬───────────────────────────┤
│🤖│ WORKSPACES           │ login.rs ×  token.rs ×           │ claude ▲ ×  codex ● ×     │
│📁│ myapp                │  40  fn login(req: Request) {    │ ╭──────────────────────╮  │
│🔍│ ▾ feat-login     ▲   │  41    let token = req           │ │ Do you want to make  │  │
│⎇ │    ▲ claude  hook    │  42      .header("x-token")      │ │ this edit?  1.Yes    │  │
│🔌│    ● codex   rule    │  43      .unwrap();              │ ╰──────────────────────╯  │
│  │ ▸ fix-cache      ◆   │                                  │ > _                       │
│  │ ▸ main (local)   ○   │       (편집기 그룹 1: Monaco)       │   (편집기 그룹 2: 에이전트)   │
│  │ infra                │                                  │                           │
│  │ ▸ tf-upgrade     ●   ├──────────────────────────────────┴───────────────────────────┤
│  │                      │ TERMINAL  SERVICES  PROBLEMS  OUTPUT                           │
│⚙ │                      │ $ pnpm dev   ▸ web :20000 ready   ▸ api :20001 ready          │
├──┴──────────────────────┴───────────────────────────────────────────────────────────────┤
│ ⎇ feat/login ↑2  ● 2 agents  ▲1  │ web:20000 api:20001 │ rust-analyzer ✓ │ UTF-8  Rust    │ 상태 표시줄
└────────────────────────────────────────────────────────────────────────────────────────┘
```

| 영역 | 내용 |
|---|---|
| 타이틀 바 | 프로젝트 ▸ 워크스페이스 전환 드롭다운, 브랜치, 가운데 검색 상자(빠른 열기·명령), 전역 주의 벨 |
| 활동 바 | 🤖 Workspaces(에이전트 허브) · 📁 Explorer · 🔍 Search · ⎇ Changes · 🔌 Ports & Services · ⚙ 설정 |
| 사이드바 | 활동 바에서 고른 뷰. 기본은 **Workspaces** (Herdr의 사이드바) |
| 편집기 영역 | 분할 가능한 그룹 그리드. 탭 종류는 **파일(Monaco) / 에이전트 / 터미널 / diff / 리뷰** 모두 같은 탭으로 다룬다 |
| 하단 패널 | Terminal · Services · Problems · Output |
| 상태 표시줄 | 브랜치·ahead, 에이전트 요약, 배정 포트, LSP 상태, 인코딩·언어 |

### 기본 레이아웃 프리셋

| 프리셋 | 배치 | 용도 |
|---|---|---|
| **Code** (기본) | 편집기 왼쪽 2/3 + 에이전트 오른쪽 1/3 | 같이 코딩 |
| **Agents** | 에이전트 터미널 그리드 (2×2 등) | 여러 에이전트 감독 (Herdr 느낌) |
| **Review** | diff 편집기 전체 + 코멘트 목록 | 리뷰 |

## 3. 창 모델

- 창 하나는 **한 번에 한 워크스페이스**를 보여 준다 (VS Code의 "폴더당 창"). 워크스페이스를 바꾸면 그 워크스페이스의 레이아웃으로 통째로 전환된다.
- Workspaces 사이드바와 주의 벨은 **모든 프로젝트**를 보여 준다. 다른 워크스페이스로 이동하는 데 창을 바꿀 필요가 없다.
- "새 창으로 열기"로 워크스페이스를 별도 창에 띄울 수 있다 (Orca에서 가장 많이 요청된 멀티 윈도우, #6074).
- 창을 닫아도 에이전트는 데몬에서 계속 돈다. 다시 열면 같은 상태로 붙는다.

## 4. 기본 단축키 (macOS, VS Code 기본값을 따름)

| 키 | 동작 | 출처 |
|---|---|---|
| `⌘P` | 빠른 열기 | VS Code |
| `⌘⇧P` | 명령 팔레트 | VS Code |
| `⌘⇧F` | 전체 검색 | VS Code |
| `⌘B` / `⌘J` | 사이드바 / 하단 패널 토글 | VS Code |
| `⌘\` | 편집기 분할 | VS Code |
| ``⌃` `` | 터미널 | VS Code |
| `⌘1`–`⌘9` | 편집기 그룹 포커스 | VS Code |
| `⌘⇧J` | **다음 주의 대상으로 점프** | Herdr·Orca |
| `⌘⇧N` | 새 워크스페이스 (worktree) | — |
| `⌘⇧T` | 현재 워크스페이스에 새 에이전트 (프로필 선택) | — |
| `⌘⇧R` | 리뷰 열기 | — |
| `⌘K ⌘W` 등 | VS Code 키 조합(chord) 지원 | VS Code |

- 키 설정은 `~/.hfc/keybindings.json`이고 VS Code `keybindings.json`과 같은 형식(`key`, `command`, `when`)을 쓴다. VS Code에서 쓰던 사용자 키 설정을 상당 부분 옮겨 올 수 있다.
- **터미널·에이전트 탭에 포커스가 있을 때**는 대부분의 키를 PTY로 보내고, 위 목록의 전역 키만 가로챈다 (VS Code의 `terminal.integrated.commandsToSkipShell` 방식).

## 5. 기술 구성

```
┌──────────────── hfc-app (Tauri v2) ────────────────┐
│  WebView (WKWebView / WebView2 / WebKitGTK)        │
│   React + TypeScript + Vite                        │
│   ├ 워크벤치 레이아웃: dockview (그룹·탭·드래그 분할) │
│   ├ 편집기: monaco-editor  (+ monaco-languageclient)│
│   ├ 터미널: @xterm/xterm (+ webgl, unicode11 애드온) │
│   ├ 아이콘: @vscode/codicons                        │
│   └ 상태: Zustand                                  │
│        ▲ Tauri invoke / Channel (바이너리)          │
│  Rust 측: hfcd 소켓 클라이언트 (hfc-proto 공유)       │
└────────────────────┬───────────────────────────────┘
                     │ Unix 소켓 (TUI와 같은 프로토콜)
                   hfcd
```

- **웹뷰는 데몬에 직접 붙지 않는다.** Tauri의 Rust 측이 소켓 연결을 갖고, 제어 메시지는 `invoke`로, PTY·LSP 바이트 스트림은 Tauri `Channel`로 웹뷰에 전달한다. 그래서 데몬은 TCP를 열 필요가 없다 ([00 §5](00-overview.md) 원칙 4).
- 프로토콜 타입은 `ts-rs`로 Rust 타입에서 TypeScript 타입을 생성한다. 데몬과 웹뷰가 같은 계약을 쓴다 (T3의 `packages/contracts` 방식).
- **보이는 터미널만 붙인다.** 숨은 탭의 에이전트는 데몬에만 상태가 있고, 탭이 보일 때 attach 스냅샷으로 복원한다. 에이전트 20개를 띄워도 웹뷰의 xterm 인스턴스는 보이는 것만큼만 존재한다 (Orca·T3의 자원 문제 회피).
- 앱 단일 인스턴스: `tauri-plugin-single-instance`로 두 번째 실행의 인자(`hfc open` 경로)를 기존 인스턴스에 넘긴다.

## 6. 편집기 (Monaco)

| 기능 | 방식 | 마일스톤 |
|---|---|---|
| 파일 열기·저장 | 데몬 `fs.read / fs.write` RPC. 저장 시 디스크 mtime·해시를 비교해 충돌 감지 | M4 |
| **에이전트가 연 파일을 고쳤을 때** | 변경 없는 버퍼는 자동 갱신. 수정 중인 버퍼는 VS Code처럼 "디스크에서 변경됨 — 비교 / 덮어쓰기 / 되돌리기" | M4 |
| 구문 강조·기본 언어 기능 | Monaco 내장 (TS/JS/JSON/CSS/HTML은 자동완성까지 내장) | M4 |
| 다른 언어 LSP (Rust, Python, Go 등) | 데몬이 언어 서버를 워크스페이스 디렉터리에서 실행하고 stdio를 스트림 프레임으로 중계 → `monaco-languageclient` | M5 |
| diff 편집기 | Monaco diff editor (리뷰, 디스크 충돌 비교) | M6 |
| 테마 | VS Code 테마 JSON(색 토큰)을 읽어 워크벤치 CSS 변수와 Monaco 테마로 변환. 기본은 자체 다크·라이트 테마 | M4 |

### LSP 중계 (M5)

```
Monaco ── monaco-languageclient ── Tauri Channel ── hfcd ── stdio ── rust-analyzer
                                                     (워크스페이스 cwd, 워크스페이스 env)
```

- 언어 서버는 **클라이언트 창마다** 하나씩 띄운다 (문서 동기화 상태가 창마다 다르기 때문). 같은 워크스페이스를 두 창에서 열면 서버도 둘이다.
- 언어 서버 명령은 `config.toml`에서 언어별로 지정한다. 기본값은 PATH에서 찾는다 (rust-analyzer, typescript-language-server, pyright-langserver, gopls). 자동 설치는 하지 않는다.
- 데몬 쪽에서 돌기 때문에 나중에 SSH 원격에서도 그대로 동작한다.

## 7. 한국어 입력 (GUI)

웹뷰에서는 Monaco와 xterm.js가 각자 숨은 textarea로 IME 조합을 처리한다. **WKWebView(Safari 엔진)에서의 한글 조합은 Chromium(VS Code)과 동작이 다를 수 있으므로** 구현 전에 반드시 검증한다.

| 대상 | 시나리오 |
|---|---|
| Monaco | 조합 중 Space·Enter·방향키·Backspace, 조합 중 탭 전환, 자동완성 팝업과 조합 동시 발생, 멀티 커서 입력 |
| xterm.js (에이전트 탭) | 조합 중 Enter (Claude Code 입력창), 조합 중 포커스 이동, 긴 한글 붙여넣기 |
| 웹 입력창 (검색, 코멘트) | 조합 중 Enter가 제출로 처리되지 않는지 (`isComposing` 확인) |

문제가 심하면 대안은 두 가지다. 해당 컴포넌트의 composition 이벤트 처리를 패치하거나, macOS에서도 Chromium 기반 웹뷰를 쓰는 방법(Tauri의 CEF 백엔드 등)을 검토한다. 스파이크 결과에 따라 결정한다.

## 8. 저작권·상표

- VS Code의 **이름·로고는 쓰지 않는다.** 구조와 조작 방식만 따른다.
- Monaco(MIT), xterm.js(MIT), dockview(MIT), codicons(아이콘 CC-BY-4.0, 코드 MIT — 표기 필요)의 라이선스 고지를 앱의 "정보" 화면에 포함한다.
