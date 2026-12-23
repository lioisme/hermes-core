# Hermes Core

AI / 토큰 게이트웨이용 재사용 Rust 인프라. 라우팅 알고리즘, 드라이버 계약, 프로토콜 변환,
모델 메타데이터 파서, 정수 가격 연산, 범용 통계를 제공합니다. 통합은 컴파일 시
이루어지며, 이 라이브러리는 게이트웨이 서비스를 실행하지 않고 특정 애플리케이션의
데이터베이스, 인증 시스템, 상업 정책을 요구하지 않습니다.

워크스페이스는 **14개 crate** —— 13개 기능 crate와 `hermes-core-kit` 파사드로 구성됩니다.
[도메인 목록](docs/DOMAIN_INVENTORY.md)은 각 공개 모듈의 기능을,
[아키텍처](docs/ARCHITECTURE.md)는 소유권과 인수 기준을,
[통합](docs/INTEGRATION.md)은 지원되는 가져오기 경로와 호환 경계를 설명합니다.

## 패키지

| 패키지 | 책임 |
|---|---|
| `hermes-core-primitives` | 시간, 금액 변환, 암호학, 네트워크 신원, 속도 제한, VLESS 프록시 링크 파싱/코덱과 프록시 헬퍼 |
| `hermes-core-ai-lexicon` | 공유 AI 용어와 모델 패밀리 어휘 |
| `hermes-core-data` | 호출자 SQL을 위한 방언 중립 쿼리 원시 타입(필터, 바인드, 페이지네이션), epoch와 결과 스칼라 타입 |
| `hermes-core-pricing` | 토큰 계량, 정수 비용, 반올림, 범용 배율 변환 |
| `hermes-core-routing` | 후보 정렬, 시도 계획, 용량, 상태, 재시도, 재매칭 결정 |
| `hermes-core-usage` | 표준 라이브러리만 사용하는 토큰/결과/시간 요약 |
| `hermes-core-modelcatalog` | 타입화된 외부 모델 사실과 소스 파서 |
| `hermes-core-drivers` | 드라이버/인증 계약, 정규 wire 타입, 전송 정책, SSE 파싱 |
| `hermes-core-protocol-openai-completions` | OpenAI Chat Completions 어댑터 |
| `hermes-core-protocol-openai-responses` | OpenAI Responses 어댑터와 입구 변환 |
| `hermes-core-protocol-anthropic-messages` | Anthropic Messages 어댑터와 입구 변환 |
| `hermes-core-protocol-gemini` | Gemini 공개 `generateContent` 변환 |
| `hermes-core-driver-support` | 재사용 벤더 스캐폴딩, 상류 인증, 상류 잔액 조회 |
| `hermes-core-kit` | 기능 crate 재노출 파사드. 추가 오케스트레이션 없음 |

## 컴파일 시 통합

로컬 체크아웃에서는 소비 프로젝트 매니페스트에 파사드를 선언합니다:

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

`hermes_core_kit::{routing, usage}`를 사용하거나 개별 기능 crate에 직접 의존합니다.
파사드의 [소스 예제](rust/kit/src/lib.rs)는 후보 정렬과 통계를 보여 주며 Cargo doctest로
검증됩니다.

path 의존은 지정 위치의 소스 체크아웃을 요구하며 registry 배포를 의미하지 않습니다.
후보 데이터, HTTP 클라이언트, 메모리 자격 증명, 영속성, 인증, 애플리케이션 정책은
소비 측이 제공합니다.

## 개발과 검증

Rust **1.96.0**은 `rust-toolchain.toml`에 고정되어 있습니다. Node.js는 경계 도구에만
필요합니다. 인접 앱 체크아웃이나 프런트엔드 빌드는 필요 없습니다.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

## 문서

- [아키텍처](docs/ARCHITECTURE.md)
- [도메인 목록](docs/DOMAIN_INVENTORY.md)
- [통합](docs/INTEGRATION.md)

## 라이선스

**AGPL-3.0-only**. [LICENSE](LICENSE)를 참고하세요. 네트워크 이용자는 프로젝트 저장소에서 대응 소스를 받을 수 있습니다. 변경 전 버전은 MIT OR Apache-2.0으로 제공됩니다.
