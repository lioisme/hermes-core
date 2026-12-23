# Hermes Core

Infraestrutura Rust reutilizável para gateways de IA e tokens: algoritmos de
encaminhamento, contratos de drivers, conversão de protocolos, parsers de metadados
de modelos, aritmética de preços inteiros e estatísticas genéricas. A integração
ocorre em tempo de compilação; a biblioteca não executa um serviço de gateway nem
exige uma base de dados, sistema de identidade ou política comercial específicos.

O workspace contém **14 crates** — 13 crates de capacidade e a fachada
`hermes-core-kit`. O [inventário de domínios](docs/DOMAIN_INVENTORY.md) lista as
capacidades de cada módulo público. A [arquitetura](docs/ARCHITECTURE.md) define
propriedade e critérios de aceitação; a [integração](docs/INTEGRATION.md) descreve
os caminhos de importação suportados e os limites de compatibilidade.

## Pacotes

| Pacote | Responsabilidade |
|---|---|
| `hermes-core-primitives` | Tempo, conversão monetária, criptografia, identidade de rede, limitação de taxa, análise/codificação de links VLESS e auxiliares de proxy |
| `hermes-core-ai-lexicon` | Terminologia de IA e vocabulários de famílias de modelos |
| `hermes-core-data` | Primitivas de consulta neutras de dialeto (filtros, vínculos, paginação) para SQL do chamador; tipos escalares de epoch e resultado |
| `hermes-core-pricing` | Medição de tokens, custos inteiros, arredondamento e escala genérica de taxas |
| `hermes-core-routing` | Ordenação de candidatos, planeamento de tentativas, capacidade, saúde, retry e rematch |
| `hermes-core-usage` | Resumos de tokens/resultados/duração apenas com a biblioteca padrão |
| `hermes-core-modelcatalog` | Factos tipados de modelos externos e parsers de fontes |
| `hermes-core-drivers` | Contratos de driver/autorização, tipos wire canónicos, política de transporte e parsing SSE |
| `hermes-core-protocol-openai-completions` | Adaptador OpenAI Chat Completions |
| `hermes-core-protocol-openai-responses` | Adaptador OpenAI Responses e conversão de entrada |
| `hermes-core-protocol-anthropic-messages` | Adaptador Anthropic Messages e conversão de entrada |
| `hermes-core-protocol-gemini` | Conversão pública `generateContent` do Gemini |
| `hermes-core-driver-support` | Scaffolding reutilizável de fornecedores, autorização e consulta de saldo upstream |
| `hermes-core-kit` | Fachada de reexportação; sem orquestração adicional |

## Integração em tempo de compilação

Num checkout local, declare a fachada no manifesto do projeto consumidor:

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

Use `hermes_core_kit::{routing, usage}` ou dependa diretamente de crates de
capacidade individuais. O [exemplo de código](rust/kit/src/lib.rs) da fachada
demonstra ordenação de candidatos e estatísticas e é verificado por doctests Cargo.

Dependências path exigem um checkout na localização indicada; não implicam publicação
em registry. O consumidor fornece dados de candidatos, clientes HTTP, credenciais em
memória, persistência, autorização e política da aplicação.

## Desenvolvimento e verificação

Rust **1.96.0** está fixado em `rust-toolchain.toml`. Node.js só é necessário para as
ferramentas de fronteira. Não é necessário checkout de aplicação vizinha nem build
de frontend.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

## Documentação

- [Arquitetura](docs/ARCHITECTURE.md)
- [Inventário de domínios](docs/DOMAIN_INVENTORY.md)
- [Integração](docs/INTEGRATION.md)

## Licença

**AGPL-3.0-only**. Ver [LICENSE](LICENSE). Os utilizadores da rede podem obter o código-fonte correspondente no repositório do projeto. As versões anteriores a esta alteração continuam disponíveis sob MIT OR Apache-2.0.
