# HubInFlowCode (`hfc`)

VS Code를 대체하는 에이전트 개발 환경(ADE). Rust 데몬 하나에 **VS Code처럼 생긴 데스크톱 앱(Tauri + Monaco)** 과 **Herdr식 TUI**가 함께 붙는다. 여러 CLI 코딩 에이전트(Claude Code, Codex 등)를 git worktree 단위로 격리해 병렬로 돌리고, 누가 내 입력을 기다리는지 바로 보여 주며, 변경을 리뷰해 에이전트에게 되돌려 보낸다.

설계 배경과 결정은 [`docs/`](docs/README.md)에 있다.

## 구성

```
crates/
  hfc-proto    프로토콜 타입·프레이밍 (ts-rs로 웹뷰 TypeScript 타입 생성)
  hfc-daemon   hfcd: PTY 세션, 상태 엔진, 워크스페이스·worktree, 파일·검색·LSP 중계, 리뷰, 격리, 체크포인트
  hfc-client   데몬 클라이언트 라이브러리 (TUI·앱·CLI·훅이 공유)
  hfc-tui      Herdr식 TUI
  hfc          단일 CLI: daemon / tui / open / ws / agent / status / mcp / hook / integrate
apps/desktop   Tauri v2 앱 (React + Monaco + xterm.js + dockview)
```

## 빌드

요구 사항: Rust(1.89 이상), Node.js 20 이상, macOS(1차 지원)·Linux·Windows(x64, ARM64). 앱 빌드에는 CMake도 필요하다(음성 입력 엔진). Windows는 Visual Studio C++ 빌드 도구가 있어야 한다.

```bash
cargo build --release                        # CLI·데몬·TUI → target/release/hfc
cd apps/desktop && npm install
npm run tauri build -- --bundles app         # 앱 → target/release/bundle/macos/HubInFlowCode.app (hfc CLI 포함)
```

## 설치 (macOS)

```bash
cp -R target/release/bundle/macos/HubInFlowCode.app /Applications/
ln -sf /Applications/HubInFlowCode.app/Contents/MacOS/hfc /usr/local/bin/hfc   # 또는 앱 명령 팔레트 → "셸 명령 설치"
hfc integrate finder                          # Finder 우클릭 → 빠른 동작 → "hfc에서 열기"
```

제거: `hfc integrate finder --remove`, 앱 삭제, `~/.hfc` 삭제.

## 설치 (Windows)

설치 파일은 GitHub Actions의 `windows` 워크플로가 만든다 (실행 결과의 Artifacts: `HubInFlowCode-windows-x64`, `HubInFlowCode-windows-arm64`). 직접 만들려면 Windows에서 다음을 실행한다.

```powershell
cd apps/desktop; npm install
npm run tauri build -- --bundles nsis        # → target\release\bundle\nsis\HubInFlowCode_<버전>_<x64|arm64>-setup.exe
```

- 설치 파일은 서명하지 않았다. 처음 실행할 때 SmartScreen이 막으면 "추가 정보 → 실행"을 누른다.
- 현재 사용자 계정에만 설치한다 (관리자 권한 불필요). 폴더를 우클릭하면 "HubInFlowCode에서 열기"가 생긴다.
- `hfc` 명령을 터미널에서 쓰려면 앱의 명령 팔레트(Ctrl+Shift+P) → "셸 명령 설치". 설치 폴더를 사용자 PATH에 넣는다.
- 기본 셸은 PowerShell 7(`pwsh`), 없으면 Windows PowerShell이다. 에이전트(claude 등)는 PATH에서 찾아 실행한다.
- 단축키는 ⌘ 대신 Ctrl을 쓴다. 터미널 안에서는 Ctrl+글자가 셸로 가므로 앱 단축키는 Ctrl+Shift+… 조합이나 명령 팔레트를 쓴다. 터미널 복사는 Ctrl+C(선택했을 때)·Ctrl+Shift+C, 붙여넣기는 Ctrl+V.
- 데몬은 `\\.\pipe\hfc-…` 명명된 파이프(본인 계정만 접근)로 듣는다. 제거: 설정 → 앱에서 제거, `%USERPROFILE%\.hfc` 삭제.

## 배포용 파일

플랫폼마다 그 플랫폼(또는 그 아키텍처 타깃)으로 빌드하고, 만든 파일은 `release/<버전>/`에 모은다 (git에는 넣지 않는다).

| 플랫폼 | 파일 | 만드는 법 (`apps/desktop`에서) |
|---|---|---|
| macOS Apple Silicon | `HubInFlowCode_<버전>_aarch64.dmg` | `npm run tauri build -- --bundles app,dmg --config "$SIGN"` |
| macOS Intel | `HubInFlowCode_<버전>_x64.dmg` | 위 명령에 `--target x86_64-apple-darwin` (먼저 `rustup target add x86_64-apple-darwin`) |
| Windows x64·ARM64 | `…_x64-setup.exe`, `…_arm64-setup.exe` | `gh workflow run windows.yml --ref main` 뒤 `gh run download <실행 번호>` |
| Linux x64·ARM64 | `…_amd64.deb`, `…_arm64.deb`, `…_amd64.AppImage`, `…_aarch64.AppImage` | Ubuntu 22.04에서 `npm run tauri build -- --bundles deb,appimage` |

- macOS의 `SIGN`은 `'{"bundle":{"macOS":{"signingIdentity":"-","hardenedRuntime":false}}}'`이다. 앱 묶음 전체를 임시(ad-hoc) 서명한다. 이 설정 없이 만든 앱은 묶음 서명이 없어 다른 Mac에서 "손상됨"으로 막힌다.
- macOS판은 Apple 공증을 받지 않았다. 내려받은 앱을 처음 열 때 막히면 시스템 설정 → 개인정보 보호 및 보안 → "그래도 열기"를 누르거나 `xattr -dr com.apple.quarantine /Applications/HubInFlowCode.app`을 실행한다.
- Linux 빌드에 필요한 패키지: `build-essential pkg-config cmake clang libssl-dev libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev patchelf`. 컨테이너처럼 FUSE가 없는 곳에서는 `APPIMAGE_EXTRACT_AND_RUN=1`을 준다.
- Linux판은 Ubuntu 22.04(glibc 2.35) 이상에서 돈다. deb는 `sudo apt install ./HubInFlowCode_<버전>_<arch>.deb`, AppImage는 실행 권한을 주고 바로 실행한다.
- 배포 전 보안 검사: `gitleaks git .`(기록 전체의 비밀 값), `cargo audit`, `apps/desktop`에서 `npm audit`.
- 공개용 소스는 `scripts/export-public.sh <대상 폴더>`로 내보낸다. 커밋된 파일만 나가고 내부 작업 기록(`checklist.md`, `context-notes.md`)과 `spikes/`는 빠진다.

## 사용

| 하고 싶은 것 | GUI | TUI / CLI |
|---|---|---|
| 폴더 열기 (`code .`) | ⌘O, Finder "hfc에서 열기", Dock에 끌어 놓기, Finder 폴더를 Workspaces 뷰에 끌어 놓기 | `hfc open .` (`--tui`, `path:line`) |
| 새 worktree 워크스페이스 | ⌘⇧N | `hfc ws new feat/login` |
| 에이전트 시작 | ⌘⇧T (프로필 선택) | `^b c` (claude), `hfc agent spawn --profile codex` |
| 음성으로 프롬프트 입력 | 터미널 오른쪽 아래 마이크 버튼을 누르고 있는 동안 말하고 떼면 받아 적어 바로 전송(Enter까지), Esc 취소. 처음 한 번 모델 1.4GB를 받고, 음성은 이 컴퓨터 안에서만 처리 | — |
| 다음에 내 손이 필요한 곳으로 | ⌘⇧J, 타이틀 바 벨 | `^b a`, `hfc status attention` |
| 파일 빠른 열기 / 전체 검색 | ⌘P / ⌘⇧F | `^b o` (`파일:줄`, 터미널 편집기로 열기) |
| 변경 리뷰 → 코멘트 → 에이전트에게 | ⌃⇧G (Changes), 거터 `+`·⌘⌥C, "에이전트에게 보내기" | `^b r` → `c` → `S` |
| 이번 턴만 보기 / 되돌리기 | Changes → "이번 턴", 체크포인트 ↺ | `^b r` → Tab |
| 서비스·포트 | Ports & Services 뷰 | `HFC_PORT_*` 환경변수 |
| 커밋·PR | Changes 커밋 상자, "푸시 · PR" (gh 필요) | git |
| 창 닫기 (에이전트는 계속) | 창 닫기 | `^b d` (detach), `hfc attach <id>` |

키 설정은 `~/.hfc/keybindings.json`(VS Code 형식)으로 바꾼다. TUI prefix는 `Ctrl+b`. 색 테마는 명령 팔레트 → "색 테마 가져오기"로 VS Code 테마 JSON을 그대로 쓴다.

## 다른 컴퓨터 연결 (LAN · Tailscale)

다른 컴퓨터의 워크스페이스·에이전트를 이 앱에서 열어 작업한다. 두 컴퓨터 모두 HubInFlowCode(같은 버전)가 필요하다. 같은 공유기·사내망이면 LAN으로, 밖에 있으면 [Tailscale](https://tailscale.com)로 붙는다. 어느 쪽이든 상호 TLS와 연결 코드로 등록한 기기만 들어온다.

1. 연결될 컴퓨터의 앱에서 사이드바 '컴퓨터'의 📡(이 컴퓨터 열어 주기) → 접속 허용, 네트워크(Tailscale만 / 같은 네트워크(LAN)도) 고르기 → **연결 코드 만들기**. 명령줄로는
   ```bash
   hfc serve on --lan   # 원격 접속 켜기 (기본 꺼짐). --lan 없이 켜면 지난 설정, --tailscale-only는 Tailscale만
   hfc serve pair       # 주소와 일회용 연결 코드 (5분, 한 번만)
   ```
   LAN을 처음 켜면 macOS가 hfc의 들어오는 연결을 허용할지 물을 수 있다 (허용해야 다른 컴퓨터가 붙는다).
2. 이 앱에서 사이드바 '컴퓨터'의 + (또는 타이틀 바 → 컴퓨터 추가)를 누르고 주소와 코드를 넣는다. 연결 코드 창의 '주소와 코드 함께 복사'로 복사한 것을 주소 칸에 붙여 넣으면 두 칸이 한 번에 채워진다.
3. 컴퓨터 줄을 누르거나 타이틀 바 드롭다운(왼쪽 PC, 오른쪽 그 PC의 워크스페이스)에서 고르면 창이 그 컴퓨터로 바뀐다. 다른 컴퓨터에서 입력을 기다리는 에이전트 수는 그 줄에 ▲로 보인다.

- 등록된 기기 확인·해제와 끄기는 같은 창(이 컴퓨터 열어 주기)에서 한다. 명령줄: `hfc serve status`, `hfc serve revoke <이름>`, `hfc serve off`.
- LAN 허용 때는 모든 IPv4 장치(0.0.0.0)에서 열고 사설망·링크 로컬·Tailscale 주소에서 온 접속만 받는다. 장치 하나로 좁히려면 `~/.hfc/config.toml`의 `[serve] lan_bind = "192.168.0.10"`.
- 다른 컴퓨터를 보는 창에서는 Finder에서 끌어 놓기·파일/이미지 붙여넣기·Finder에 표시를 쓸 수 없다 (경로가 이 컴퓨터의 것이라서). 폴더 열기는 그 컴퓨터의 경로를 글로 넣는다.
- 연결이 끊기면 다시 붙을 때까지 위에 띠가 보이고, 붙으면 터미널이 그대로 이어진다.

## 원격 (SSH)

원격 머신에 `hfc`를 설치해 두면 데몬·에이전트·파일·언어 서버가 모두 원격에서 돌고, 화면만 로컬에서 본다.

```bash
hfc --remote devbox                      # TUI (ssh -T devbox hfc proxy)
hfc --remote devbox agent spawn --profile claude
HFC_REMOTE=devbox open -a HubInFlowCode  # 앱도 같은 방식 (HFC_REMOTE 환경변수)
hfc --remote-command "ssh -p 2222 devbox ~/.cargo/bin/hfc proxy" tui   # PATH에 hfc가 없을 때
```

경로는 원격 기준이다 (`hfc --remote devbox open /home/me/app --no-ui`).

## 자동화

```bash
hfc schedule add --cron "0 9 * * 1-5" --profile claude --prompt "밤사이 실패한 CI를 확인하고 고쳐 줘" --worktree
hfc heartbeat 42 --cron "*/10 * * * *" --prompt "PR 리뷰 코멘트가 달렸으면 반영해 줘"   # 일하는 중이면 건너뜀
hfc schedule ls | pause <id> | resume <id> | run <id> | rm <id>
hfc loop --profile claude --prompt "이 버그 고쳐 줘" --verify-check "cargo test" --max-iterations 5
hfc loop --profile claude --prompt "..." --verify "API 문서와 구현이 일치하는가" --verifier codex
```

## 설정

`~/.hfc/config.toml` (전역)

```toml
[os]
open_target = "gui"        # gui | tui
terminal = "ghostty"       # TUI로 열 때 새 창: terminal | iterm2 | ghostty | wezterm | kitty

[notify]
os = true                  # 에이전트가 입력을 기다리거나 끝나면 macOS 알림

[agent.claude]             # 기본 제공 (훅으로 정확한 상태 감지, 대화 재개)
command = ["claude"]
hooks = "claude"
resume = ["claude", "--resume", "{agent_session_id}"]

[agent.aider]              # 아무 CLI 에이전트나 추가 (화면 규칙으로 상태 감지)
command = ["aider"]
rules = "generic"

[lsp.rust]                 # 언어 서버 (기본값: rust-analyzer, typescript-language-server, pyright, gopls, clangd)
command = ["rust-analyzer"]
```

레포 루트 `hfc.toml` (워크스페이스 격리 — 실행 명령은 처음 한 번 승인을 받는다)

```toml
[workspace]
base = "origin/main"

[worktree]
include = [".env"]                 # 새 worktree로 복사
share = ["node_modules"]           # 심볼릭 링크로 공유

[scripts]
setup = "pnpm install"
teardown = "docker compose down -v"

[ports]
names = ["web", "api", "db"]       # → HFC_PORT_WEB, HFC_PORT_API, HFC_PORT_DB (워크스페이스마다 다름)

[env]
COMPOSE_PROJECT_NAME = "myapp-${HFC_WORKSPACE}"
DATABASE_URL = "postgres://localhost:${HFC_PORT_DB}/myapp_${HFC_WORKSPACE}"

[services.web]
command = "pnpm dev --port ${HFC_PORT_WEB}"
ready = { http = "http://localhost:${HFC_PORT_WEB}" }
restart = true
```

`hfc.toml`의 실행 명령·준비 확인 대상·`[env]` 값은 처음 한 번(그리고 바뀔 때마다) 승인해야 적용된다 — 앱의 Ports & Services 뷰 또는 `hfc ws trust <워크스페이스>`.

화면 규칙은 `~/.hfc/rules/<이름>.toml`로 덮어쓰고 `hfc status reload-rules`, 판정 근거는 `hfc status explain <세션>`.

## 에이전트가 에이전트를 부리기

```bash
hfc agent spawn --profile codex --prompt "테스트 작성"     # → session id
hfc agent wait 42 --until done,blocked --timeout 30m
hfc agent read 42 --lines 50
hfc agent send 42 "리뷰 반영해줘" --submit
```

MCP 서버로도 같은 도구를 제공한다: `claude mcp add hfc -- hfc mcp` (도구: hfc_sessions, hfc_spawn, hfc_send, hfc_read, hfc_wait, hfc_attention).

## 테스트

```bash
cargo test                                            # 단위·통합 테스트 (데몬은 임시 HFC_HOME에서 실행)
cargo test --release -p hfc-daemon --test m4_files -- --ignored   # 10만 파일 빠른 열기 성능
HFC_HOME=/tmp/hfc-test HFC_SELFTEST=<src/main.rs가 있는 git 레포> \
  target/release/bundle/macos/HubInFlowCode.app/Contents/MacOS/hfc-desktop   # GUI 자가 테스트 (화면 없이 동작)
```

## 알려진 제한·수동 확인 항목

- 한글 IME 조합(조합 중 Space·Enter·방향키)은 자동화할 수 없어 직접 확인이 필요하다 — GUI(WKWebView의 Monaco·xterm.js)와 TUI(각 터미널 앱).
- Codex는 사용자 `notify` 설정을 덮지 않기 위해 훅을 주입하지 않고 화면 규칙으로만 상태를 판정한다.
- 모바일은 아직 지원하지 않는다 (설계만 열어 둠).
- Windows: 탐색기에서 파일을 터미널로 끌어다 놓기는 아직 안 된다(붙여넣기는 된다). 설치 파일은 서명하지 않았다. 실제 claude 실행·마이크는 Windows PC에서 직접 확인해야 한다.
- 텔레메트리·자동 업데이트 없음. 데몬은 `~/.hfc/hfc.sock`(0600)만 연다.
