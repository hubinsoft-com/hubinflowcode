# 02. 에이전트 런타임

## 1. 세션 = PTY + VT 상태

데몬은 세션마다 다음을 소유한다.

| 구성 | 역할 |
|---|---|
| PTY 마스터 (`portable-pty`) | 에이전트 프로세스의 입출력 |
| VT 상태 (`alacritty_terminal::Term`) | 현재 화면·스크롤백. attach 스냅샷과 화면 규칙 판정에 사용 |
| 출력 링버퍼 | 최근 바이트 (재동기화, `hfc agent read`용) |
| 상태 레코드 | 현재 상태, 출처, 신뢰도, 마지막 변경 시각, 사용자가 본 시각 |

세션은 에이전트든 일반 셸이든 똑같은 구조다. "에이전트"는 프로필이 붙은 세션일 뿐이다.

### PTY에 주입하는 환경변수

```
HFC_SOCKET=~/.hfc/hfc.sock     # 훅·CLI가 데몬을 찾는 경로
HFC_SESSION_ID=42
HFC_WORKSPACE=feat-login        # 워크스페이스 slug
HFC_PORT, HFC_PORT_0..N         # 배정된 포트 (03 문서)
TERM=xterm-256color, COLORTERM=truecolor
+ hfc.toml [env] 항목
```

## 2. 에이전트 프로필

`~/.hfc/config.toml`(전역)과 `hfc.toml`(레포)에 정의한다. 내장 프로필은 claude, codex, shell이고 사용자가 얼마든지 추가할 수 있다 (Orca #2284 "커스텀 프리셋 불가" 해결).

```toml
[agent.claude]
command = ["claude"]
hooks = "claude"                      # 내장 훅 어댑터 이름 (없으면 생략)
rules = "claude"                      # 화면 규칙 세트
resume = ["claude", "--resume", "{agent_session_id}"]

[agent.codex]
command = ["codex"]
hooks = "codex"
rules = "codex"
resume = ["codex", "resume", "{agent_session_id}"]

[agent.gemini]                        # 훅 없이 화면 규칙만 쓰는 예
command = ["gemini"]
rules = "gemini"

[agent.shell]
command = ["$SHELL", "-l"]
```

## 3. 상태 엔진

### 3.1 상태 머신

| 상태 | 의미 | 아이콘(안) |
|---|---|---|
| `working` | 에이전트가 일하는 중 | ● (회전) |
| `blocked` | **사용자 입력·권한 승인을 기다림** | ▲ (강조색) |
| `done` | 턴이 끝났고 **사용자가 아직 안 봄** | ◆ |
| `idle` | 끝났고 사용자가 봤음, 또는 프롬프트 대기 | ○ |
| `exited` | 프로세스 종료 (exit code 표시) | ✕ |
| `unknown` | 판정 근거 없음 | ? |

- Herdr의 5단계에 Orca의 "완료 후 미확인"을 `done`/`idle` 분리로 합쳤다.
- `done → idle` 전이는 사용자가 해당 pane에 포커스했을 때 일어난다.
- **주의 전파**: 세션 → 워크스페이스 → 프로젝트 순으로 가장 급한 상태가 위로 올라간다. 우선순위는 `blocked > done > exited(비정상) > working > idle`.

### 3.2 판정 근거 (우선순위 순)

| 순위 | 출처 | 신뢰도 | 대상 |
|---|---|---|---|
| 1 | **훅** — 에이전트가 이벤트를 데몬에 직접 보고 | 높음 | Claude Code, Codex 등 훅을 지원하는 에이전트 |
| 2 | **자가 보고** — 프로그램이 `hfc status set ...` 실행 또는 OSC 시퀀스 출력 | 높음 | 사용자 스크립트, 향후 협력 도구 |
| 3 | **화면 규칙** — VT 화면 하단을 정규식 규칙과 대조 | 중간 | 훅이 없는 모든 에이전트 |
| 4 | **추정** — 출력 활동량, 프로세스 종료, BEL | 낮음 | 판정 근거가 전혀 없을 때 |

- 높은 순위의 근거가 최근(설정 가능, 기본 30초) 있었다면 낮은 순위는 무시한다. 단, 훅이 `working`이라 했는데 화면 규칙이 권한 프롬프트를 잡으면 `blocked`로 올린다 (훅 누락 대비).
- 상태 레코드에 **출처와 신뢰도를 항상 기록**하고 UI에서 보여 준다 (예: `▲ blocked · hook`).
- `hfc status explain <session>`은 어떤 근거가 어떤 규칙/이벤트로 판정됐는지 출력한다 (Herdr `agent explain` 참고).

### 3.3 훅 주입 — 사용자 설정을 건드리지 않는다

훅은 **세션을 띄울 때 CLI 인자로만 주입**한다. `~/.claude/settings.json`이나 `~/.codex/config.toml`은 수정하지 않는다.

| 에이전트 | 주입 방법 (구현 전 검증 필요) | 받는 이벤트 → 상태 |
|---|---|---|
| Claude Code | `claude --settings '<JSON>'`으로 hooks 추가 | `UserPromptSubmit`·`PreToolUse` → working, `Notification`(권한 요청) → blocked, `Stop` → done, `SessionStart` → agent_session_id 수집 |
| Codex | `codex -c 'notify=["hfc","hook","codex"]'` | 턴 완료 → done. 승인 대기는 화면 규칙으로 보완 |

훅 명령은 모두 `hfc hook <agent> <event>`다. stdin의 JSON을 읽어 `HFC_SOCKET`으로 `hook.report`를 보내고 즉시 끝난다. 데몬이 없어도 에이전트를 막지 않도록 **타임아웃 200ms, 실패 시 조용히 0으로 종료**한다.

> 검증 항목: `--settings`가 사용자 hooks와 병합되는지(덮어쓰지 않는지), Codex `notify` 페이로드 형식과 승인 대기 이벤트 유무.

### 3.4 화면 규칙

```toml
# 내장: rules/claude.toml  /  사용자 덮어쓰기: ~/.hfc/rules/claude.toml
[[rule]]
state = "blocked"
region = "bottom:15"                 # 화면 하단 15줄
pattern = '(?m)Do you want to (proceed|make this edit)'
[[rule]]
state = "working"
region = "bottom:6"
pattern = '(?m)esc to interrupt'
[[rule]]
state = "idle"
region = "bottom:6"
pattern = '(?m)^\s*>\s*$'
```

- 판정 시점은 PTY 출력 후 디바운스(100ms) 또는 1초 주기 중 먼저 오는 쪽이다. 화면 전체가 아니라 지정 영역만 본다.
- 규칙은 파일로 배포하고, 사용자 파일이 내장 파일을 덮어쓴다. 원격 자동 갱신은 하지 않는다 (예측 가능성 우선).
- 프로세스 감지: 세션의 포그라운드 프로세스 그룹 이름(`tcgetpgrp` → pid → 실행 파일 이름)으로 셸 안에서 나중에 실행된 에이전트도 알아본다. 셸에서 `claude`를 직접 쳐도 claude 규칙이 붙는다.

### 3.5 알림

상태가 `blocked` 또는 `done`으로 바뀌면 Notifier가 처리한다.

- 그 pane을 지금 보고 있으면 알리지 않는다.
- TUI 안: 주의 목록(벨) 카운트 증가, 사이드바 강조.
- OS 알림: `notify-rust` (설정으로 끄기 가능). 클릭 동작은 MVP에서 지원하지 않는다.
- 워크스페이스별 음소거.

## 4. 입력 전달

- 키 입력은 클라이언트가 바이트로 인코딩해 PTY 입력 프레임으로 보낸다.
- **텍스트 주입**(리뷰 코멘트 전송, `hfc agent send`)은 브래킷 붙여넣기(`ESC[200~ … ESC[201~`)로 감싸고, `submit=true`면 뒤에 Enter를 보낸다. 에이전트가 브래킷 붙여넣기를 끄고 있으면(DECSET 2004 미설정) 일반 입력으로 보낸다. VT 상태에서 모드를 확인한다.
- 원격에서 붙여넣기가 이중으로 감싸지는 문제(Herdr 이슈)를 피하기 위해 **감싸기는 데몬에서 한 번만** 한다.

## 5. 세션 복원

- 훅으로 받은 `agent_session_id`를 `sessions` 테이블에 저장한다.
- 데몬이 재시작되면 이전에 살아 있던 세션을 "중단됨"으로 표시하고, 프로필에 `resume` 템플릿이 있으면 **재개 버튼(키)** 을 보여 준다. 자동으로 재실행하지는 않는다 (의도치 않은 토큰 사용 방지).
- 레이아웃(탭·분할)은 워크스페이스별로 저장해 복원한다.

## 6. 에이전트용 제어 CLI (M8)

에이전트가 다른 에이전트를 부릴 수 있게 같은 바이너리로 제공한다 (Herdr `hc`, Paseo MCP 참고).

```bash
hfc agent spawn --workspace feat-login --profile codex --prompt "테스트 작성"   # → session id
hfc agent send 42 "리뷰 반영해줘" --submit
hfc agent wait 42 --until done,blocked --timeout 30m
hfc agent read 42 --lines 200          # 화면/스크롤백 텍스트
hfc agent list --json
```

- `wait`는 상태 엔진 이벤트를 구독하므로 폴링하지 않는다.
- 같은 기능을 나중에 MCP 서버(`hfc mcp`)로 노출한다. MVP에서는 CLI만 만든다.
- `hfc loop --worker <profile> --verify-check "cargo test"`(Paseo loop 패턴)은 이 CLI 위의 얇은 래퍼로 후순위에 둔다.

## 7. 확장 지점 — 구조화 어댑터

PTY가 기본이지만 세션 트레이트를 두 구현이 가능하게 정의해 둔다.

```rust
trait AgentBackend {
    fn spawn(&mut self, spec: SpawnSpec) -> Result<()>;
    fn write_input(&mut self, bytes: &[u8]) -> Result<()>;
    fn resize(&mut self, cols: u16, rows: u16) -> Result<()>;
    fn capabilities(&self) -> Capabilities; // steer, rollback, structured_diff ...
}
```

MVP 구현은 `PtyBackend` 하나다. 나중에 Codex app-server나 Claude Agent SDK 백엔드를 추가하면 `capabilities`에 따라 UI 기능을 켠다 (T3의 capability 선언 방식).
