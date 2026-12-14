# Comparação e decisão do motor de transporte HTTP

Este documento registra a avaliação técnica da issue `#2` (`[P0-02]`) para o motor HTTP compartilhado em Rust (`crates/myhttp-transport`) usado tanto pela CLI (`myhttp-engine`) quanto pela futura integração da interface desktop.

## Comparação de alternativas

| Critério | `curl` via subprocesso (`myhttp/transport.py`) | `reqwest` | `hyper` + `hyper-util` + `hyper-rustls` + `rustls` (escolhido) |
| --- | --- | --- | --- |
| **HTTP/1.1 e HTTP/2** | Depende do binário `curl` instalado no sistema | Suportado | Suportado nativamente via ALPN (`h2`, `http/1.1`) |
| **Cabeçalhos repetidos e ordem** | Exige parsing textual frágil de `--dump-header` | `HeaderMap` preserva múltiplos valores, mas a API de redirecionamento é menos transparente | Controle direto de `http::HeaderMap` no envio e coleta ordenada na resposta |
| **Redirecionamentos** | Não segue por padrão; exige flags externas e expõe pouco controle por salto | Política configurável, porém menos visibilidade de cada salto sem hooks extras | Padrão `RedirectPolicy::None` (3xx direto como o `curl`) e `Follow` explícito com histórico por salto e remoção de `Authorization`/`Cookie` em cross-origin |
| **Limite de corpo em streaming** | `--max-filesize` só falha no código 63 ao final/limite do `curl` | Precisa ler stream manual com `bytes_stream()` | Leitura quadro a quadro (`BodyExt::frame`) com rejeição imediata por `Content-Length` ou acúmulo em voo |
| **Timeout e cancelamento** | Polling a cada 100 ms em `Popen.communicate()` + `kill()` | Cancelável via drop da future; timeout global | `CancelHandle` (`CancellationToken`) cooperativo em `tokio::select!` + timeout explícito de conexão e troca |
| **TLS e certificados** | OpenSSL/GnuTLS do sistema | `rustls` ou `native-tls` | `rustls` (`ring`) + `rustls-native-certs`, verificação estrita habilitada por padrão e suporte direto a CAs adicionais (`TlsOptions`) |
| **Categorização de erros** | Mensagem livre do `stderr` do `curl` | `reqwest::Error` agrupa parte das causas sem granularidade uniforme de TLS/DNS | `ErrorKind` estruturado (`invalid_request`, `dns`, `connect`, `tls`, `timeout`, `cancelled`, `redirect_limit`, `body_too_large`, `protocol`) sem vazar credenciais |
| **Thread da interface** | Thread Python bloqueada esperando subprocesso | Requer runtime Tokio próprio | `HttpRuntime` encapsula Tokio multi-thread e expõe `spawn_send` não bloqueante (`InFlightRequest`) e `send_blocking` |
| **Evolução para `#19` (cookies, proxy, mTLS)** | Flags de CLI acopladas ao `curl` | Cookies/proxy embutidos, mTLS mais rígido na configuração por requisição | Camada própria de `Client`/`Connector` pronta para acoplar cookie jar por workspace, proxy HTTP/SOCKS, CA adicional e cliente mTLS |

## Decisão

Adotar **`hyper` 1 + `hyper-util` + `hyper-rustls` + `rustls` (`ring`) + `rustls-native-certs`** no crate dedicado `myhttp-transport`.

Motivações principais:
1. **Controle explícito sobre o protocolo e segurança**: garante paridade com o comportamento atual do protótipo Python (`RedirectPolicy::None` por padrão, timeout de conexão de 10 s, timeout total de 30 s, limite de corpo de 16 MiB e prévia de 512 KiB) sem depender de subprocessos nem de `curl` instalado.
2. **Separação clara entre núcleo e rede**: `myhttp-core` permanece puro (modelos, variáveis, preparação e migração) e `myhttp-transport` recebe apenas `PreparedRequest`.
3. **Pronto para UI e CLI**: `HttpRuntime::spawn_send` retorna imediatamente sem travar a thread de interface e permite cancelamento cooperativo imediato via `CancelHandle`; a CLI usa `HttpRuntime::send_blocking` no subcomando `myhttp-engine send`.
4. **Dependências reproduzíveis no Linux**: uso do provedor criptográfico `ring` no `rustls` evita dependência de toolchain C++ (`cmake`/`aws-lc-rs`) em builds de distribuição Ubuntu.

## Cobertura de verificação

A suíte de integração em `crates/myhttp-transport/tests/transport.rs` e `crates/myhttp-engine/tests/check.rs` valida contra servidores locais em loopback (`127.0.0.1`):
- HTTP/1.1 (`POST`, query, corpo JSON, prévia binária e truncamento seguro de UTF-8);
- HTTP/2 sobre TLS (ALPN `h2`) com CA de teste e rejeição padrão (`ErrorKind::Tls`) para certificado não confiável;
- Cabeçalhos repetidos na requisição e na resposta (`Set-Cookie`, `WWW-Authenticate`);
- Redirecionamentos desativados por padrão, seguimento com registro de saltos, conversão `POST` → `GET` em `303`, remoção de `Authorization` em cross-origin e detecção de loop (`ErrorKind::RedirectLimit`);
- Timeout (`ErrorKind::Timeout`), cancelamento prévio e em voo (`ErrorKind::Cancelled`) sem bloquear a thread chamadora;
- Limite de corpo por `Content-Length` e por streaming chunked (`ErrorKind::BodyTooLarge`), além de `HEAD` sem corpo;
- Respostas `401`/`403` preservadas como `HttpResponse` inspecionável separadas de falhas `Connect` e `Dns`;
- Execução ponta a ponta do comando `myhttp-engine send --json` sem expor segredos no `stdout`/`stderr`.
