# Avaliação de GraphQL, WebSocket, SSE e gRPC

Issue #29 (backlog P3-02). Base: commit `938287f`, ramo `coord/aval-protocolos`. Documento de decisão. Nenhum servidor real foi testado e não houve acesso à internet.

## Recomendação

1. **GraphQL primeiro**: pequeno a médio. Uma query é um POST JSON, pelo caminho HTTP que já existe. A janela já tinha o editor de query e variáveis, que era recusado no envio e no salvamento; a issue #178 liga os dois ao envio, ao salvamento e ao rascunho.
2. **SSE em seguida**: médio. É o primeiro passo do fluxo de streaming, que WebSocket e gRPC também exigem. Pela leitura, não precisa de crate novo.
3. **WebSocket e gRPC ficam de fora por enquanto**: grandes. Reabrir quando houver um serviço real que o mantenedor ou um usuário de teste precise. Para gRPC, o serviço também precisa ter `.proto` ou reflection.

A ordem vem de custo, impacto na janela e capacidade de teste local. **Frequência de uso não foi medida**: hoje só o mantenedor usa o myhttp. O backlog também condiciona P3-02 a P1-11 (validação com 3 a 5 usuários). Nenhuma caixa do backlog está marcada `[x]`, então o registro não mostra se essa validação aconteceu. Por isso a ordem vale como provisória até P1-11 ser confirmado.

## Fatos (lidos no repositório)

**Demanda**
- Só o mantenedor usa o myhttp (informado pelo mantenedor). Não há dado de frequência no repositório. `docs/pesquisa-de-mercado.md:27` exige evidência de uso antes de cada candidato.
- Os importadores reconhecem GraphQL, gRPC e WebSocket como itens sem suporte: `crates/myhttp-core/src/insomnia.rs:797-798` e `crates/myhttp-core/src/import.rs:725`. Isso mostra que esses itens aparecem em exportações, não quantos usuários os têm. Uma busca no repositório não encontra nenhum importador que trate SSE.

**Transporte** (`crates/myhttp-transport`)
- HTTP/2 é negociado por ALPN só em TLS (`src/client.rs:52-60`). Para `http://`, pela leitura, o cliente usa HTTP/1.1; gRPC sem TLS não funcionaria. Não executado.
- Esquemas aceitos: só `http` e `https` (`src/client.rs:140`). Não há `ws` nem `wss`.
- O corpo é juntado inteiro em `read_limited_body` (`src/client.rs:400-435`) e só volta no fim. Trailers são ignorados: só `frame.data_ref()` é lido (`src/client.rs:426-432`).
- O timeout total de 30 s (`src/config.rs:11`) cobre a troca inteira, corpo incluído (`src/client.rs:116-121`). O cliente de arquivos usa `Duration::MAX` (`prototypes/desktop/src/live_http.rs:31-34`), precedente para envio sem limite total.
- Cancelamento cooperativo por `CancelHandle` (`src/config.rs:184-206`). Ao cancelar, o que já chegou é descartado.
- Limite de corpo de 16 MiB (`src/config.rs:12-13`), com erro ao passar (`src/client.rs:428-429`).
- `InFlightRequest` entrega um único `Result` (`src/runtime.rs:17-19`).
- CONNECT do proxy só para `https` (`src/proxy.rs:244`).

**Janela** (`prototypes/desktop`)
- `BodyKind::GraphQl` existe, com editores de query e variáveis (`src/body.rs:29, 80-81, 117-118`).
- Antes da #178, o envio, o salvamento e a cópia cURL recusavam o GraphQL. Agora o envio é `POST` JSON com `query` e `variables` (campo opcional `graphql` no workspace), e as três operações o aceitam; `docs/guia-janela-rust.md` e `docs/arquitetura-rust.md` descrevem o formato.
- `Form` ganhou `graphql_query` e `graphql_variables` com a #178 (antes da #178 não tinha esses campos).
- A validação JSON das variáveis roda ao montar o editor de corpo (`src/body.rs:450-451`). O custo com variáveis grandes não foi medido.
- A resposta é montada a partir do `Exchange` completo (`src/response_model.rs`), com limites de linhas e de busca em `src/response_model.rs:14-19`.

**Formato e histórico**
- `BodyType` tem `None`, `Json`, `Text` e `Form` (`crates/myhttp-core/src/workspace.rs:161-172`). `Request` guarda campos desconhecidos em `extra` (`workspace.rs:89-90`).
- `upload` entrou como campo opcional sem mudar a versão, com `body_type` em `Nenhum` por compatibilidade (`docs/arquitetura-rust.md:67-69`).
- A resolução de `{{variáveis}}` é feita campo a campo, em `resolve_fields` (`crates/myhttp-core/src/request.rs:284-286`), pela função `resolve` (`request.rs:299-317`).
- O design já prevê o envio GraphQL como `{"query": ..., "variables": ...}` (`docs/design/workspace.md:234`).
- O histórico guarda status, versão, tamanho e duração. `Entry::new` zera `body` e `extra` (`crates/myhttp-history/src/entry.rs:88-92`) e marca `body_omitted` (`entry.rs:185`). Os caminhos do `upload` continuam no histórico.

**Dependências**: os dois `Cargo.lock` (raiz e `prototypes/desktop`) têm `h2`, `hyper`, `http-body-util` e `tokio-util`. Não têm crate de WebSocket, protobuf nem gRPC (busca por nome).

## Suposições (sem medida)
- Quantos usuários usam cada protocolo.
- Quais servidores reais exigem h2c ou reflection.
- Que um parser de `text/event-stream` cabe em poucas centenas de linhas, sem crate.

## A confirmar (sem internet)
- Nomes e versões de crates de WebSocket e protobuf (por exemplo `tokio-tungstenite` e `prost`) e se atendem ao caso.
- Se o upgrade de WebSocket funciona com o cliente hyper atual, com proxy e com `wss`.
- Ferramentas de depuração: `curl -N` (SSE), `websocat` ou `wscat` (WebSocket), `grpcurl` (gRPC) e GraphiQL (GraphQL). Opções e disponibilidade não conferidas.
- Que erros de GraphQL costumam vir em `errors` com HTTP 200.
- Que o status gRPC fica nos trailers, e que o cancelamento de stream se comporta como descrito abaixo.
- Se o MCP (P3-04) pode reaproveitar a base de SSE.

## Impacto para o usuário (suposição, sem dado de uso)
- **GraphQL**: hoje existe um editor de query e variáveis que não envia nem salva. O ganho é o envio funcionar.
- **SSE**: pela leitura, um stream que termina antes de 30 s chega como texto único; um stream contínuo termina em tempo esgotado (`src/client.rs:119-121`). O ganho é ver os eventos à medida que chegam.
- **WebSocket e gRPC**: hoje não há como enviar. O ganho é um uso que hoje é impossível na janela.

## Tamanho e dependências

Escala: **pequeno** = 1 PR, 1 a 2 crates, sem API nova. **Médio** = 2 a 3 PRs, muda uma API compartilhada. **Grande** = várias PRs, dependência nova e modelo novo.

| Candidato | Faixa | Motivo | Dependência nova | Depuração |
|---|---|---|---|---|
| GraphQL | Pequeno a médio | Liga o `Form` aos dois campos, remove a recusa, acrescenta um campo opcional no workspace, e ajusta cópia cURL, exportação e histórico | Nenhuma | Erro costuma vir em `errors` com HTTP 200 (a confirmar); GraphiQL (a confirmar) |
| SSE | Médio | Resposta em partes, sem total de 30 s para stream e estado de stream na janela | Nenhuma prevista (a confirmar) | Lista de eventos com horário; `curl -N` (a confirmar) |
| WebSocket | Grande | Upgrade, quadros nos dois sentidos, sessão, proxy `ws`, cookies no handshake | Crate de WebSocket (a confirmar) | Log de quadros com direção e código de fechamento; websocat (a confirmar) |
| gRPC | Grande | h2c, trailers, schema por `.proto` ou reflection, editor binário | Crate protobuf/gRPC (a confirmar) | Status e metadados nos trailers; grpcurl (a confirmar) |

Não há medida de ritmo: os 40 commits do log têm todos a mesma data (2026-12-22), então não dá para tirar velocidade do histórico.

## Teste local e risco de desempenho

| Candidato | Teste local | Risco de desempenho |
|---|---|---|
| GraphQL | Sim: POST JSON em loopback, como em `crates/myhttp-transport/tests/transport.rs` | Variáveis grandes validadas a cada montagem do editor. Corpo limitado a 16 MiB. |
| SSE | Sim: resposta chunked em loopback, já usada nos testes de limite | Guardar o stream inteiro sem teto. Redesenhar a lista a cada evento. Reconstruir o texto inteiro a cada evento. |
| WebSocket | Parcial: o servidor de teste já usa `with_upgrades` e `hyper::upgrade::on` (`tests/transport.rs:120, 845`), mas não há cliente WS | Mensagens sem limite. Fila de envio sem contrapressão. Redesenho por mensagem. |
| gRPC | Parcial: h2 sobre TLS com ALPN já é testado; h2c e trailers não | Mensagem binária inteira na memória. Decodificação. O histórico guarda HTTP 200 mesmo com erro gRPC, porque `Outcome` não conhece o status gRPC. |

## O que muda por protocolo

| Ponto | GraphQL | SSE | WebSocket | gRPC |
|---|---|---|---|---|
| HTTP/2 | Não muda | Não muda | Upgrade é HTTP/1.1; em `wss` o ALPN teria de anunciar só `http/1.1` (a confirmar). Hoje o cliente também oferece h2 (`client.rs:55-56`) | Muda: h2c e trailers |
| Leitura em partes | Não muda | Muda: canal de quadros | Muda: leitura e escrita simultâneas | Muda: quadros e trailers |
| Cancelamento | Não muda | Reaproveita `CancelHandle`; guardar o parcial muda | Reaproveita; fechamento com código | Reaproveita; cancelamento de stream (a confirmar) |
| Limites de tamanho | Não muda (16 MiB) | Por evento e total na tela | Por mensagem e total | Por mensagem gRPC |
| Limite de tempo | Não muda | Total de 30 s não vale para stream | Sem total; com ping | Deadline gRPC opcional |
| Janela | Liga o editor ao `Form` | Estado de stream e lista de eventos | Sessão com envio e log | Editor de mensagem, status e metadados |
| Workspace | Campo opcional `graphql` (query e variáveis); `body_type` continua `Nenhum`, como em `upload` | Nenhuma mudança obrigatória: o modo stream pode ser reconhecido pelo `Content-Type: text/event-stream` (a confirmar) | Tipo novo; URL `ws`/`wss` | Caminho do `.proto` ou reflection; método |
| Histórico | Muda pouco: `Entry::new` zera o campo novo e marca `body_omitted` | Só status final e bytes | Não cabe no modelo atual | Status gRPC fica nos trailers (a confirmar) |

**GraphQL no formato e no envio.** O campo opcional guarda a query e as variáveis como texto. No envio, cada um é resolvido com `resolve_fields` (`request.rs:284-286`). Em seguida, as variáveis já resolvidas são validadas como JSON e só então o envelope `{"query", "variables"}` é montado com `serde_json`. Assim, um valor com aspas não quebra o JSON, porque o envelope não passa por substituição de texto. Esta ordem é a proposta; não foi testada.

## Decisão e o que reabre WebSocket e gRPC
- **WebSocket** volta quando houver um serviço real que precise dele e o upgrade em HTTP/1.1 estiver validado.
- **gRPC** volta quando houver um serviço real com `.proto` ou reflection. Se ele não usar TLS, h2c entra no escopo e o custo sobe.
- **SSE** começa depois de GraphQL. A primeira PR é a resposta em partes no transporte, sem mudar a janela.

## Critérios da issue

| Critério | Onde o documento atende | Situação |
|---|---|---|
| Estimar trabalho e dependências por protocolo, incluindo depuração | "Tamanho e dependências" e "O que muda por protocolo" | Atendido; sem medida de ritmo |
| Selecionar por frequência, impacto e teste local | "Recomendação", "Impacto para o usuário" e "Teste local e risco de desempenho" | Parcial: frequência sem dado |
| Documentar decisão e riscos de desempenho | "Recomendação", "Teste local e risco de desempenho" e "Decisão" | Atendido |

## Perguntas para o mantenedor
1. Quais APIs com GraphQL, SSE, WebSocket ou gRPC você usa hoje, e em quantas? O relatório de importação das suas coleções mostra os itens sem suporte; nenhum importador trata SSE.
2. Os serviços gRPC que você atende aceitam HTTP/2 sem TLS, e expõem reflection ou `.proto`?
3. Você aceita que uma resposta em stream fique fora do timeout total de 30 s e que o transporte passe a entregar o corpo em partes?
