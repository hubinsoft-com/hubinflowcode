# ADE 분석 자료

새 ADE(Agentic Development Environment)를 만들기 위해 기존 도구 4개의 장단점을 조사한 자료다. 조사 기준일은 2026-12-10이다.

| 문서 | 내용 |
|---|---|
| [01-orca.md](01-orca.md) | Orca (stablyai/orca) — PTY 래핑 기반, 기능이 가장 많은 에이전트 IDE |
| [02-t3code.md](02-t3code.md) | T3 Code (pingdotgg/t3code) — 프로토콜 어댑터 기반 컨트롤 플레인 |
| [03-herdr.md](03-herdr.md) | Herdr (herdrdev/herdr) — Rust 기반 에이전트용 터미널 런타임 |
| [04-paseo.md](04-paseo.md) | Paseo (getpaseo/paseo) — 셀프호스트 데몬 기반 오케스트레이터 |
| [05-comparison.md](05-comparison.md) | 비교표, 공통 문제, 통합 ADE 방향 초안, 결정이 필요한 질문 |

새 ADE 설계 문서는 [design/00-overview.md](design/00-overview.md)부터 읽는다. 구현 현황은 [design/06-roadmap.md](design/06-roadmap.md) 맨 위, 사용법은 루트 [README](../README.md)에 있다.

각 도구 문서는 개요 → 아키텍처 → 기능 → UX → 장점 → 단점 → 한 줄 요약 → 새 ADE에 가져올 것 → 출처 순서로 되어 있다.

웹 검색과 공식 문서·GitHub 이슈를 근거로 작성했으며, 확인하지 못한 내용은 본문에 "미확인"으로 표시했다. 별 수·이슈 수 등 수치는 빠르게 변하므로 조사 시점 기준으로만 본다.
