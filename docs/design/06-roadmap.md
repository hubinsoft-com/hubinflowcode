# 06. 로드맵

## 구현 현황 (2026-12-10)

M0~M8 모두 구현했다. 자동 테스트 64개와 GUI 자가 테스트 15단계가 통과하고, 릴리스 앱(25MB)도 자가 테스트를 통과한다. 데몬은 유휴 13MB, 세션 10개가 계속 출력할 때 18MB·CPU 2.1%다.

| 마일스톤 | 상태 | 남은 것 (사용자 확인) |
|---|---|---|
| M0 뼈대 | 완료 | — |
| M1 터미널 + 최소 TUI | 완료 | 실제 한글 IME 조합 (터미널 앱별) |
| M2 GUI 셸·워크스페이스·열기 | 완료 | Finder 메뉴 노출, Dock 끌어 놓기 |
| M3 상태·알림 | 완료 (실제 Claude Code로 검증) | — |
| M4 편집기 | 완료 | WKWebView Monaco 한글 IME |
| M5 LSP | 완료 (clangd로 검증) | 사용 언어 서버 설치, **1주 도그푸딩** |
| M6 리뷰 | 완료 (GUI + TUI `^b r`) | — |
| M7 격리 | 완료 | — |
| M8 체크포인트·자동화 | 완료 (+ `hfc mcp`) | — |

후순위 중 구현한 것: MCP 서버, TUI 리뷰 모드, `hfc agent` 제어 CLI, **SSH 원격**(`hfc proxy` 중계, CLI·TUI·앱 — 앱 자가 테스트 17단계를 원격 중계로 통과), **VS Code 테마 JSON 가져오기**, **Schedule/Heartbeat**, **`hfc loop`**(셸 검증·검증 에이전트), **TUI 빠른 열기·터미널 편집기**, rust-analyzer 실검증과 새 프로젝트 파일 감지 시 언어 서버 재시작.
이번 범위에서 제외: 모바일·E2E 릴레이(원격은 SSH로 대체), Windows, 구조화 어댑터(app-server·Agent SDK, PTY로 대체).

목적이 "VS Code 대체"이므로 **매일 VS Code 대신 hfc를 열 수 있는 시점(M5)** 을 첫 번째 큰 목표로 잡았다. 데몬을 먼저 만들고, 가장 싸게 데몬을 검증할 수 있는 최소 TUI(M1)로 확인한 뒤, 주 화면인 GUI를 쌓는다. 각 마일스톤은 완료 조건을 만족해야 다음으로 넘어간다. 1차 지원 플랫폼은 macOS, 2차는 Linux다.

| 마일스톤 | 내용 | 완료 조건 |
|---|---|---|
| **M0 뼈대** | Cargo workspace, `hfc daemon start/stop/status`, 잠금 파일, 소켓, 프레이밍, `hello` 버전 협상, `ts-rs` 타입 생성 | 데몬 두 번째 실행이 기존 데몬에 붙는다. proto 버전이 다르면 명확한 오류. 단위 테스트 통과 |
| **M1 터미널 세션 + 최소 TUI** | PTY 세션 spawn/kill, VT 상태, attach 스냅샷 + 스트림, resize, detach/attach, 단일 pane TUI | vim·htop·claude가 깨지지 않게 그려진다. detach 후 reattach해도 화면 유지. TUI 한국어 입력 매트릭스 통과 ([05 §5](05-tui.md)) |
| **M2 GUI 셸 + 워크스페이스 + 열기** | Tauri 앱, 워크벤치 레이아웃(활동 바·사이드바·편집기 그룹·패널·상태 표시줄), xterm.js 에이전트·터미널 탭, Workspaces 뷰, 프로젝트·worktree 생성/아카이브, include·share, `hfc open`, 창 라우팅, Finder 빠른 동작, 셸 명령 설치 | Finder에서 폴더 우클릭 → "hfc에서 열기" → 앱 창에 그 워크스페이스와 에이전트 탭이 뜬다. 앱이 이미 떠 있으면 그 창이 전환된다. xterm.js 한글 입력 통과 |
| **M3 상태 엔진·알림** | Claude/Codex 훅 주입, 화면 규칙, 추정, 신뢰도 표시, `status explain`, 주의 전파, `⌘⇧J` 점프(TUI는 prefix `a`), OS 알림. GUI·TUI 공통 | Claude Code 권한 프롬프트가 2초 안에 `blocked`로 표시. 사용자 설정 파일 변경 0건 |
| **M4 편집기** | Monaco 편집기·탭·분할, `fs` RPC, 디스크 변경 감지·충돌 처리, Explorer, 빠른 열기, Search, 테마, VS Code 형식 키 설정 | Monaco 한글 입력 매트릭스 통과 ([08 §7](08-gui.md)). 빠른 열기가 10만 파일 레포에서 100ms 안에 첫 결과 |
| **M5 LSP → VS Code 대체 1차** | 데몬 LSP 중계, `monaco-languageclient`, Problems 패널, 정의로 이동·참조·이름 바꾸기·자동완성 | **사용자가 1주일 동안 VS Code를 열지 않고 일상 작업을 한다** (도그푸딩) |
| **M6 리뷰** | Changes 뷰, Monaco diff 편집기(미커밋/브랜치), 줄 코멘트, 일괄 전송 | 코멘트 3개를 달아 전송하면 에이전트 입력창에 한 덩어리로 들어간다 |
| **M7 격리 고도화** | `hfc.toml` 전체, 포트 배정, env 템플릿, setup/teardown, 신뢰 승인, 서비스 감독, Ports & Services 뷰 | 같은 레포 워크스페이스 2개가 각자 dev 서버·docker compose를 충돌 없이 동시에 띄운다 |
| **M8 체크포인트·자동화 기반** | 턴별 체크포인트와 "이번 턴" diff, 파일 되돌리기, 세션 재개, `hfc agent spawn/send/wait/read`, 커밋·`gh pr create` | 에이전트가 `hfc agent`로 다른 에이전트를 띄우고 완료를 기다릴 수 있다. 체크포인트 ref가 사용자 브랜치·인덱스를 바꾸지 않음 |

## TUI 진행

TUI는 보조 화면이다. M1에서 데몬 검증용 최소 형태로 시작하고, 데몬 기능이 생길 때마다 싸게 붙일 수 있는 것만 따라간다.

| 시점 | TUI 범위 |
|---|---|
| M1 | 단일 pane, attach/detach |
| M2–M3 | Workspaces 사이드바, 탭·분할, 상태 아이콘, 주의 점프 (Herdr 수준) |
| M8 이후 | 리뷰 모드, 터미널 에디터 pane, 빠른 열기 |

## 후순위 (설계만 열어 둠)

| 항목 | 준비해 둔 지점 |
|---|---|
| SSH 원격 (`hfc --remote host`) | 전송 계층 트레이트, stdio 프레이밍, LSP·파일 작업이 모두 데몬 쪽 ([01 §3.1](01-architecture.md)) |
| MCP 서버 (`hfc mcp`) | `hfc agent` CLI와 같은 RPC 사용 |
| loop / handoff / advisor 패턴 | `hfc agent` 위의 래퍼 |
| Schedule / Heartbeat | 이벤트 로그 + 세션 spawn/send |
| 구조화 어댑터 (Codex app-server, Claude Agent SDK) → GUI 채팅 뷰 | `AgentBackend` 트레이트, capability 선언 ([02 §7](02-agent-runtime.md)) |
| PR Watch / CI 실패 재전송 | `gh` 연동 |
| 에이전트 출력의 `path:line` 클릭 → 편집기 | xterm.js 링크 제공자 + `editor.open` |
| Markdown 미리보기 | 웹뷰라 비용이 낮음 |
| URL 스킴 `hfc://` | Tauri 딥링크 플러그인 |
| E2E 릴레이·모바일 | 데몬/클라이언트 분리 |
| Linux 파일 관리자 통합, Windows | [07 §4](07-vscode-replacement.md), `portable-pty` ConPTY, WebView2 |

## 결정 기록

| 질문 | 결정 (2026-12-10) |
|---|---|
| 이름 | HubInFlowCode / `hfc` |
| VS Code 관계 | **대체** |
| 화면 | Tauri GUI(주) + TUI(보조) |
| 편집기 | GUI는 Monaco, TUI는 터미널 에디터 pane |
| UI 방향 | VS Code + Herdr |
| TUI prefix 키 | `Ctrl+b` 기본, 설정으로 변경·복수 지정 |
| 저장소 | git |

## 열린 질문

1. **공개 여부·라이선스** — 오픈소스로 공개할지에 따라 의존성 라이선스 점검 범위가 달라진다.
2. **WKWebView 한글 입력** — 스파이크 결과가 나쁘면 Chromium 기반 웹뷰 검토 여부를 다시 결정한다 ([08 §7](08-gui.md)).
