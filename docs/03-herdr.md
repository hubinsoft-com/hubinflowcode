# Herdr 분석

> 조사 기준일 2026-12-10. 확인하지 못한 내용은 "미확인"으로 표시했다.

## 1. 개요

| 항목 | 내용 |
|---|---|
| 개발 | Can Celik (GitHub `ogulcancelik` → 현재 `herdrdev/herdr`). 2026-09 시드 600만 달러 (Bessemer 리드, YC·e2vc, 엔젤 Tobi Lütke·Dane Knecht 등) |
| 라이선스 | Apache 2.0 (TUI, herdr-core, 데스크톱 앱 모두 오픈소스) |
| 형태 | ① **Herdr TUI**: 터미널 안에서 도는 Rust 단일 바이너리, Electron 없음 ② **herdr-core + `hc` CLI**: 헤드리스 런타임 (2026-10-29) ③ **데스크톱/모바일 앱**: herdr-core 클라이언트 (모바일 2026-11-09). TUI와 앱은 서버가 달라 에이전트를 공유하지 않는다 |
| 기술 스택 | Rust. 터미널 엔진은 libghostty-vt로 추정 (미확인) |
| 플랫폼 | TUI: macOS·Linux·Windows(일부 베타). 데스크톱 앱: macOS Apple Silicon, Linux x86_64/arm64(Vulkan), Windows x86_64 |
| 지원 에이전트 | 통합 설치 18종 (Claude Code, Codex, Copilot CLI, Cursor Agent, OpenCode, Droid, Devin, Kimi, Qwen, Grok 등), 감지만 지원 (Amp, Kiro, Gemini CLI, Cline 등). 총 22종 기본 감지 |
| 가격 | 무료. "Herdr Cloud"(머신 연결 릴레이)는 대기자 명단 단계 |
| 활동성 | 별 약 55.1k, 커밋 1,889, 열린 이슈 546. 저장소 생성 2026-03-27, 최신 정식 v0.9.5(2026-10-14) |

## 2. 핵심 아키텍처

- **실행 방식**: 백그라운드 서버가 PTY·자식 프로세스·레이아웃을 직접 소유하는 서버-클라이언트 구조다. tmux 래핑도, SDK 래핑도 아니다. 에이전트를 "감싸거나 대체하지 않고 터미널을 소유"한다. 0.9부터 클라이언트가 UI를 그려서 클라이언트 하나가 여러 서버를 보여준다.
- **원격**: `herdr --remote`(얇은 클라이언트), `herdr machine add`로 SSH 머신을 추가해 사이드바 하나에서 함께 본다.
- **병렬 격리**: `herdr worktree create --cwd <repo> --branch <name>` → `~/.herdr/worktrees/<repo>/<branch>`에 worktree를 만들고 워크스페이스로 연다. 삭제 시 커밋 안 된 변경이 있으면 막는다. 단, 자동 격리는 없어 같은 체크아웃의 에이전트끼리는 충돌할 수 있다.
- **상태 감지** (이 도구의 핵심)
  - TUI: 패인의 프로세스를 식별한 뒤, 화면 하단을 "screen manifest" 규칙과 대조해 `working / blocked / done / idle / unknown`으로 판정한다.
  - 규칙은 herdr.dev에서 원격 갱신되며 `~/.config/herdr/agent-detection/<agent>.toml`로 로컬 덮어쓰기가 된다. `herdr agent explain`으로 판정 근거를 볼 수 있다.
  - herdr-core: 화면을 읽지 않고, 프로그램이 **OSC 7501 (Program Status Protocol)** 로 스스로 상태를 보고하게 한다.
- **상태 저장**: 클라이언트를 닫거나 SSH가 끊겨도 프로세스는 유지된다. 서버/머신 재시작 시 프로세스는 죽고 레이아웃과 통합 설치된 에이전트 세션만 복원된다.

## 3. 주요 기능

- 세션 → 워크스페이스(레포) → 탭 → 패인 → 에이전트 계층. 주의가 필요한 상태가 패인 → 탭 → 워크스페이스로 전파 표시된다.
- 사이드바의 에이전트별 상태 아이콘.
- detach/reattach (`ctrl+b q` / `herdr`).
- 멀티 머신 (SSH, Tailscale).
- **에이전트 간 오케스트레이션 API**: CLI·소켓 API로 에이전트가 패인을 만들고, 다른 에이전트를 띄우고, 프롬프트를 보내고, 상대가 blocked가 될 때까지 기다린다. herdr-core는 `hc run --bg / send / wait / read`, `hc schema`로 OpenRPC 스펙 출력.
- 통합 설치(`herdr integration install <agent>`)로 세션 복원.
- worktree 생성/삭제 명령과 `worktree.created` 플러그인 이벤트.
- 플러그인 마켓(2,000개 이상). 데스크톱 앱은 레이아웃·모드(mod)로 꾸미고, `AGENTS.md`로 에이전트가 UI를 직접 고치게 하는 구조.
- Kitty 그래픽 프로토콜 지원.
- 모바일 앱: SSH 직접 연결, 계정 불필요, 음성 답장·스크린샷 붙여넣기.

## 4. UX 특징

- **단축키**: tmux식 prefix `ctrl+b`. `v` 세로 분할, `-` 가로 분할, `c` 새 탭, `n/p` 탭 이동, `w` 워크스페이스, `z` 줌, `q` detach, `?` 도움말. prefix를 여러 개 둘 수 있다.
- 마우스 클릭·드래그·분할 지원.
- **레이아웃**: 사이드바 위에 워크스페이스, 아래에 에이전트 목록. 데스크톱 앱은 Herdr / Terminals / Herdr 98 기본, Board / Chat / Mission / Pasture 선택 설치.
- **알림**: `[ui.toast]`로 앱 안 / 바깥 터미널 / OS 알림 선택, 지연·위치 설정. 보고 있는 탭의 알림은 띄우지 않는다.
- **diff/리뷰**: 내장 diff 뷰어나 리뷰 UI는 확인되지 않음 (사실상 없음). 작업 그래프·승인 정책도 없다.

## 5. 장점

1. **"누가 내 손을 기다리나"를 한눈에** — 에이전트 10개 이상을 돌리는 사용자에게 상태 사이드바가 최고라는 평 (HN 404점 스레드에서 가장 많이 언급).
2. **에이전트 종류 무관** — Claude Code와 Codex를 나란히 돌리고, 사용량이 남은 모델로 일을 넘기기 쉽다.
3. **세션 지속성** — SSH 끊김, 노트북 덮기에도 작업이 이어진다.
4. **가볍고 개방적** — Rust 단일 바이너리, 계정 불필요, TUI 텔레메트리 없음, Apache 2.0.
5. **완성도** — "카테고리에서 가장 다듬어진 도구", 기본값이 합리적이라는 평.
6. **에이전트가 에이전트를 부리는 API** — 소켓/OpenRPC로 상위 에이전트가 하위 에이전트를 띄우고 기다릴 수 있다.

## 6. 단점 / 한계

1. **tmux 대비 가치 논란** — 에이전트를 안 쓰면 tmux와 차이가 없다는 반응.
2. **화면 읽기 기반 상태 감지의 오판** — 셸 명령 대기 중 에이전트가 idle로 표시, Copilot CLI 미감지(#6373, #6380), goose 오탐(#6403), Devin 규칙 미작동(#6360). tmux·샌드박스 래퍼 안에서는 감지 실패.
3. **입력/붙여넣기 버그** — Windows Claude Code 패인 붙여넣기 불가(#6371, p1), 원격 bracketed paste 이중 래핑, iPad/Android 키보드 문제.
4. **TUI ↔ 앱 분열** — 서버·에이전트를 공유하지 않고 하위 호환이 없다. 새 앱에서 에이전트가 무작위로 죽는다는 보고.
5. **신뢰 문제** — VC 투자 후 수익화 불투명, 데스크톱 앱 텔레메트리 기본 켜짐, 자동 업데이트 기본 켜짐.
6. **구조적 공백** — 파일 변경 격리·공유 메모리·작업 그래프 없음, 서버 중지 시 전체 프로세스 종료, CLI는 한 번에 머신 하나, 모드 샌드박스 없음, jj 미지원, 서브에이전트 미표시, prefix 학습 비용.
7. **Windows 제약** — 직접 attach 불가, `--handoff` 미지원, 클립보드 이미지 브리지 없음.

## 7. 한 줄 요약

tmux처럼 터미널을 직접 소유하는 Rust 서버이면서, 화면 규칙(또는 OSC 7501 자가 보고)으로 22종 에이전트 상태를 알아내고, 소켓 API로 에이전트끼리 서로 띄우고 지시하게 해 주는 "에이전트용 터미널 런타임".

## 8. 새 ADE에 가져올 것

- **상태 머신 5단계** (`working / blocked / done / idle / unknown`)와 상위 계층으로의 주의 전파.
- **상태 감지의 이중 전략**: 기본은 자가 보고 프로토콜(OSC 7501류·훅), 보조로 화면 규칙. 규칙은 파일로 덮어쓰기 가능하게, `explain`으로 디버깅 가능하게.
- **PTY 소유 데몬 + 얇은 클라이언트** 구조로 detach/원격/모바일을 한 번에 해결.
- **OpenRPC 스키마를 내보내는 제어 API** — 에이전트가 ADE를 조작할 수 있게.
- 피할 것: 클라이언트별 서버 분열, 텔레메트리·자동 업데이트 기본 켜짐, 리뷰/diff 부재.

## 출처

- https://github.com/herdrdev/herdr · https://github.com/herdrdev/herdr/releases · https://github.com/herdrdev/herdr/issues
- https://herdr.dev · https://herdr.dev/tui/ · https://herdr.dev/core/ · https://herdr.dev/tui/docs/agents/ · https://herdr.dev/docs/integrations/
- https://herdr.dev/blog/herdr-raised-a-seed/
- https://flaviocopes.com/herdr/ · https://www.eesel.ai/blog/herdr
- https://news.ycombinator.com/item?id=50298436 · https://hn.svelte.dev/item/48756578
- https://runtimewire.com/article/herdr-raises-6m-seed-ai-agent-runtime
- https://betterstack.com/community/guides/ai/herdr-ai-agent/ · https://dev.to/pvgomes/herdr-is-tmux-for-coding-agents-3h2a
- 참고: 별 수는 출처마다 다르다 (eesel 11월 47.2k, GitHub 12월 55.1k).
