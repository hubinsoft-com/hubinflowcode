# 10. Windows판 (데스크톱 앱 전체)

> 2026-12-21. 사용자 결정: 원격용 데몬만이 아니라 **데스크톱 앱 전체**를 Windows로 옮긴다. 설치 파일은 **x64**와 **ARM64** 두 가지.
> 확인은 GitHub Actions의 Windows 러너로 한다(이 Mac에는 Windows가 없다). 실제 claude·마이크 확인은 사용자의 Windows PC.

[09 §6](09-remote-hosts.md)의 "Windows 데몬" 표를 그대로 따르고, 그 위에 앱을 올린다. 09의 S4(Windows 데몬)는 이 문서의 W1과 같은 일이다.

## 1. 원칙

- macOS·Linux 동작은 바꾸지 않는다. OS마다 다른 부분은 `platform/{unix,windows}.rs`로 옮기고, 기존 테스트가 그대로 통과하는지 먼저 본다.
- Windows에서 안 되는 기능은 숨기지 않고 "아직 지원하지 않습니다"로 알린다. 조용히 아무 일도 하지 않는 버튼을 두지 않는다.
- 데몬이 주는 경로는 `C:/Users/…`처럼 `/`로 통일한다(09 §4). 화면의 경로 처리 코드를 그대로 쓰기 위해서다.

## 2. OS에 따라 달라지는 것

| 항목 | macOS·Linux | Windows |
|---|---|---|
| 앱 ↔ 데몬 | Unix 소켓 `~/.hfc/hfc.sock` (0600) | 명명된 파이프 `\\.\pipe\hfc-<홈 경로 해시>`, 본인 계정만 허용, 원격 거부 |
| 터미널 | PTY | ConPTY (`portable-pty`). 프로세스가 끝나면 ConPTY를 닫아야 읽기가 끝난다 |
| 기본 셸 | `$SHELL -l` | PowerShell 7(`pwsh`) → 없으면 Windows PowerShell |
| 에이전트 실행 | `$SHELL -lic '명령'` | `pwsh -NoLogo -Command "& '명령' …"` |
| 세션 끝내기 | `killpg` | `taskkill /T /F` (자식까지) |
| 데몬 분리 실행 | `setsid` | 콘솔 없는 새 프로세스 그룹 (`CREATE_NO_WINDOW`) |
| 프로세스 목록·작업 폴더 | `ps`, `lsof` | `sysinfo` 크레이트 |
| 열린 포트 | `lsof` | `netstat -ano` |
| 포그라운드 프로세스 | `process_group_leader` | 없음 → 세션 프로세스 트리에서 에이전트를 찾는다 |
| Claude 훅 | 셸 명령 `'…/hfc' hook claude` | 훅에 `"shell": "powershell"`을 지정하고 `& '…\hfc.exe' hook claude` |
| 휴지통 | `~/.Trash`로 이동 | 휴지통(`trash` 크레이트) |
| 심볼릭 링크 | 그대로 | 시도하고, 권한이 없으면 디렉터리는 junction, 파일은 복사 |
| 실행 권한 비트 | 복원 | 없음 |
| 알림 | `osascript` | PowerShell 토스트 |
| URL·폴더 열기 | `open` | `explorer` |
| 확장 설치 | `shasum`, `unzip` | `certutil`, `tar`(Windows 10 기본 포함) |
| 단축키 | ⌘ | Ctrl (터미널 안에서는 Ctrl+C 등을 셸로 보낸다 → 복사·붙여넣기는 Ctrl+Shift+C/V) |
| 음성 입력 | Metal | CPU (cpal은 WASAPI) |
| 설치 | `.app` | NSIS 설치 파일(사용자 단위, 관리자 권한 불필요), WebView2 필요 |

## 3. 단계

| 단계 | 내용 | 끝났다고 보는 기준 |
|---|---|---|
| W0 | 계획, 이 Mac에서 Windows 컴파일 확인(cargo-xwin), GitHub Actions 워크플로 | 러너에서 빌드가 돈다 |
| W1 | 데몬·CLI: platform 분리 → 파이프, ConPTY, PowerShell, 프로세스 정보, 파일 | 러너에서 데몬 통합 테스트(세션 실행·입출력·파일·git) 통과 |
| W2 | 앱: 사이드카·설치 파일(x64, ARM64), 데몬 실행, 단축키, 터미널 복사·붙여넣기 | 러너에서 앱 자가 테스트(워크스페이스 열기·터미널) 통과, 설치 파일 2개 |
| W3 | Mac 전용이던 기능: 음성 입력, 이미지 붙여넣기, 탐색기에서 끌어 놓기, 알림, `hfc` PATH 등록, 탐색기 우클릭 | 기능별 자가 테스트 |
| W4 | 사용자의 Windows PC에서 확인 (claude 실행·훅·재개, 한글 입력, 마이크) | 사용자 확인 |

## 4. 알려진 제약

- 설치 파일에 코드 서명이 없어 처음 실행할 때 SmartScreen 경고가 뜬다. 서명 인증서는 따로 정한다.
- ARM64 러너를 비공개 저장소에서 쓸 수 없으면 x64 러너에서 ARM64로 교차 컴파일한다(테스트는 x64에서만).
- 열린 파일은 지울 수 없다. worktree 아카이브 전에 그 워크스페이스의 세션을 끝낸다.
- 탐색기에서 파일을 터미널로 끌어다 놓기는 아직 없다: Tauri의 끌어 놓기 가로채기를 켜면 탭 끌기(HTML5)가 죽고, 끄면 WebView2가 파일 경로를 주지 않는다. 붙여넣기(Ctrl+V)는 된다.
- 터미널 안에서 Ctrl+글자는 셸·에이전트로 간다. 앱 단축키 중 Ctrl+글자 하나짜리(Ctrl+P, Ctrl+B 등)는 터미널 밖에서만 듣고, 터미널에서는 Ctrl+Shift+… 조합과 명령 팔레트를 쓴다.
- 데몬·앱은 핸들 상속 없이 띄운다 (`platform::spawn_detached`). std의 `Command`로 띄우면 호출자의 출력 파이프를 물려받아 호출자가 멈춘다.
- `[확인 필요]` Windows판 Claude Code·Codex의 화면 규칙(상태 판정)이 macOS와 같은가 — W4에서 본다.
