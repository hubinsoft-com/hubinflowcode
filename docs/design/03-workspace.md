# 03. 워크스페이스와 격리

## 1. 계층

```
Project (git 레포 하나)
 └─ Workspace (작업 하나 = 브랜치 하나)
     ├─ kind: local     → 레포 체크아웃을 그대로 사용
     └─ kind: worktree  → ~/.hfc/worktrees/<repo>/<slug> 에 git worktree
         ├─ Session (에이전트, 셸) × N
         ├─ Service (dev 서버 등, 감독 실행) × N   — M7
         └─ Port lease × N
```

- 워크스페이스는 에이전트와 독립적이다. 에이전트 없이 만들 수 있고, 한 워크스페이스에 여러 에이전트(예: 구현 + 리뷰)를 둘 수 있다 (Paseo).
- slug는 브랜치명에서 만든다 (`feat/login` → `feat-login`). 포트·환경변수·DB 이름의 접미사로 쓰인다.

## 2. 워크스페이스 생성 흐름

```
hfc ws new feat/login --base origin/main --agent claude
 1. git fetch (base가 원격 ref일 때)
 2. git worktree add -b feat/login ~/.hfc/worktrees/<repo>/feat-login origin/main
 3. include 파일 복사 (.env 등)
 4. share 디렉터리 symlink (node_modules 등)
 5. 포트 배정 → HFC_PORT_* 결정
 6. env 템플릿 전개
 7. setup 스크립트 실행 (출력은 워크스페이스의 "setup" 세션으로 보임)
 8. 에이전트 세션 시작 (setup 성공 후)
```

- 각 단계는 이벤트 로그에 남고 실패하면 거기서 멈춘다. 이미 만든 worktree는 지우지 않고 "setup 실패" 상태로 둔다. 사용자가 고쳐서 재시도할 수 있게 하기 위해서다.
- 2~7단계는 백그라운드로 돌고 TUI는 즉시 반환한다 (Orca의 백그라운드 생성).

## 3. 레포 설정 파일 `hfc.toml`

레포 루트에 둔다. 없으면 기본값으로 동작한다.

```toml
[workspace]
base = "origin/main"                  # 기본 기준 ref
default_agent = "claude"

[worktree]
include = [".env", ".env.local"]      # 복사 (gitignore된 파일)
share = ["node_modules", ".venv"]     # symlink (공유해도 되는 무거운 디렉터리)

[scripts]
setup = "pnpm install"
teardown = "docker compose down -v"

[ports]
names = ["web", "api", "db"]          # → HFC_PORT_WEB, HFC_PORT_API, HFC_PORT_DB, HFC_PORT(첫 번째)

[env]                                 # 워크스페이스마다 다른 값을 만드는 템플릿
COMPOSE_PROJECT_NAME = "myapp-${HFC_WORKSPACE}"
DATABASE_URL = "postgres://localhost:${HFC_PORT_DB}/myapp_${HFC_WORKSPACE}"
VITE_API_URL = "http://localhost:${HFC_PORT_API}"

[services.web]                        # M7: 감독 실행
command = "pnpm dev --port ${HFC_PORT_WEB}"
ready = { http = "http://localhost:${HFC_PORT_WEB}" }

[services.db]
command = "docker compose up db"
```

- 호환성: `hfc.toml`이 없고 `.worktreeinclude`가 있으면 그것을 `include`로 읽는다 (Orca·Paseo 공통 관례).
- `hfc.toml`을 신뢰하지 않은 레포에서 처음 실행할 때는 setup/teardown/services 명령을 보여 주고 **한 번 승인**을 받는다. 승인 기록은 파일 해시와 함께 저장하고, 파일이 바뀌면 다시 묻는다.

## 4. 격리 범위 — 경쟁 도구가 못 한 부분

| 충돌 대상 | 해결 방법 | 경쟁 도구 |
|---|---|---|
| 파일·브랜치 | git worktree | 4개 모두 |
| gitignore 파일 (.env) | `include` 복사 | Orca, Paseo |
| 무거운 의존성 | `share` symlink | Orca |
| **포트** | 데몬이 포트를 배정하고 `HFC_PORT_*`로 주입 | Paseo만 |
| **Docker 컨테이너·네트워크·볼륨** | `COMPOSE_PROJECT_NAME`에 slug를 넣는 템플릿 | 없음 |
| **로컬 DB** | DB 이름·포트에 slug/포트를 넣는 템플릿 | 없음 |
| 서비스 수명 | 아카이브 시 teardown + 서비스 종료 | Paseo |

핵심 아이디어는 "격리를 직접 구현하지 않고 **충돌하지 않는 이름과 포트를 만들어 환경변수로 넘기는 것**"이다. Docker나 DB를 데몬이 직접 다루지 않으므로 단순하고, 어떤 스택에도 적용된다.

### 포트 배정

- 범위는 기본 `20000–29999`이고 설정으로 바꿀 수 있다.
- 워크스페이스마다 연속 블록을 잡고 `port_leases`에 기록한다. 배정 전 실제로 `bind`해 보고 쓰는 중이면 다음 블록으로 넘어간다.
- 같은 워크스페이스는 재시작해도 같은 포트를 받는다 (북마크·OAuth 콜백 URL이 깨지지 않게).
- 아카이브하면 반납한다.

## 5. 아카이브

```
hfc ws archive feat-login
 1. 실행 중 세션이 있으면 확인 후 종료
 2. 서비스 종료 → teardown 스크립트
 3. 커밋 안 된 변경이 있으면 중단 (--force로만 진행)   ← Herdr 방식
 4. git worktree remove
 5. 포트 반납, 상태 archived
```

- 브랜치는 지우지 않는다. 지우려면 `--delete-branch`.
- `kind = local` 워크스페이스는 worktree를 지우지 않는다.

## 6. 서비스 감독 (M7)

- `services.*`를 워크스페이스의 특수 세션(PTY)으로 실행한다. 그래서 TUI에서 터미널처럼 로그를 볼 수 있다.
- `ready` 조건(http, tcp, 로그 정규식)을 만족하면 "ready", 프로세스가 죽으면 "crashed"로 표시하고 재시작 키를 준다. 자동 재시작은 옵션이다.
- 에이전트도 `hfc service status/restart <name>`으로 다룰 수 있다.
