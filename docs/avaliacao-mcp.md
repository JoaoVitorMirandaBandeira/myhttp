# Avaliação: testes de MCP e funções (#32)

## Recomendação

Recomendo **não incorporar MCP e funções à primeira versão do myhttp**; manter
`prototypes/mcp/` como avaliação independente e reavaliar depois do motor HTTP,
do runner e da interface atuais. Se o mantenedor decidir incluir no futuro, o
recorte seguro é pequeno: MCP por **stdio** e um adaptador de função que é um
executável local lendo JSON na entrada e escrevendo JSON na saída, ambos
reutilizando o modelo de ambientes, casos e mascaramento já existente. Isso não
exige embutir interpretador de scripts nem oferecer MCP sobre HTTP/SSE.

## O que o protótipo provou

O crate isolado `prototypes/mcp/` (workspace próprio, `publish = false`,
licença MIT, só `serde_json` e biblioteca padrão) conecta a um servidor MCP falso
por stdio, faz `initialize`, `notifications/initialized`, `tools/list` e
`tools/call`, e mostra ferramenta, argumentos, resposta ou erro e duração. Também
executa arquivos de casos (`ferramenta`, `argumentos`, `esperado`) contra o
servidor MCP e contra um executável de função; qualquer caso falho devolve saída
diferente de zero. Um `esperado` com `isError: true` passa quando a resposta é
igual, e resposta sem `result` nem `error` é erro de protocolo. A validação de
esquema é mínima (`type`, `enum`, `required`, `properties`, `items`) e cobre o esquema `inputSchema` das ferramentas ou
`esquemas` declarado no arquivo de casos de função.

Os testes determinísticos, sem rede, usam `fake-mcp` e `fake-funcao` com uma
ferramenta que responde, uma que retorna erro, uma que demora cinco segundos e
uma que escreve lixo não JSON. Também verificam que prazo e cancelamento
matam e colhem o processo filho (o teste confere que o PID some de `/proc`).
Também cobrem entrada maior que o pipe com filho que não lê (estoura o prazo),
filho que responde e sai sem ler (não reprova por EPIPE), neto que segura a
saída (não prende o programa e morre com o grupo) e cancelamento no meio dos
casos (sai com 130 e conta os que não rodaram).
O comando do servidor é sempre passado depois de `--` e executado direto, sem
shell. Para repetir, a partir da raiz do repositório:

```sh
cargo build --offline --manifest-path prototypes/mcp/Cargo.toml
prototypes/mcp/target/debug/mcp-proto listar -- prototypes/mcp/target/debug/fake-mcp
prototypes/mcp/target/debug/mcp-proto chamar responder --argumentos '{"texto":"oi"}' --prazo-ms 1000 -- prototypes/mcp/target/debug/fake-mcp
prototypes/mcp/target/debug/mcp-proto chamar erro --argumentos '{}' --prazo-ms 1000 -- prototypes/mcp/target/debug/fake-mcp
prototypes/mcp/target/debug/mcp-proto chamar lenta --argumentos '{}' --prazo-ms 100 -- prototypes/mcp/target/debug/fake-mcp
prototypes/mcp/target/debug/mcp-proto casos prototypes/mcp/casos/mcp.json -- prototypes/mcp/target/debug/fake-mcp
prototypes/mcp/target/debug/mcp-proto funcao prototypes/mcp/casos/funcao.json -- prototypes/mcp/target/debug/fake-funcao
```

```text
ferramenta: responder
argumentos: {"texto":"oi"}
resposta: {"content":[{"text":"{\"texto\":\"oi\"}","type":"text"}],"isError":false}
erro: nenhum
duracao_ms: 0
ferramenta: erro
argumentos: {}
resposta: {"content":[{"text":"falha proposital","type":"text"}],"isError":true}
erro: a ferramenta retornou isError=true
duracao_ms: 0
ferramenta: lenta
argumentos: {}
resposta: nenhuma
erro: prazo de 100 ms excedido; processo filho encerrado
duracao_ms: 100
OK responder-eco (10 ms)
  ferramenta: responder
  argumentos: {"texto":"oi"}
  esperado: {"content":[{"text":"{\"texto\":\"oi\"}","type":"text"}],"isError":false}
  obtido: {"content":[{"text":"{\"texto\":\"oi\"}","type":"text"}],"isError":false}
OK responder-segundo (11 ms)
  ferramenta: responder
  argumentos: {"texto":"segundo caso"}
  esperado: {"content":[{"text":"{\"texto\":\"segundo caso\"}","type":"text"}],"isError":false}
  obtido: {"content":[{"text":"{\"texto\":\"segundo caso\"}","type":"text"}],"isError":false}
resumo: 2 passaram, 0 falharam
```

A saída de `listar` trouxe 4 ferramentas (`responder`, `erro`, `lenta`, `lixo`),
os esquemas JSON e `duracao_ms: 10`; `chamar` mostra sempre `ferramenta`,
`argumentos`, `resposta` (ou `nenhuma`), `erro` (ou `nenhum`) e `duracao_ms`.

## O que não foi provado

Não houve teste com servidor MCP real, nem com HTTP/SSE/Streamable HTTP,
cabeçalhos, TLS, proxy, OAuth ou autorização. Também não foram testados TLS,
redirect, streaming, respostas grandes, paginação real, requisições do servidor
para o cliente, notificações de progresso, cancelamento no protocolo, nem
encerramento gracioso negociado. A interface gráfica, histórico e persistência
de casos também ficaram fora. O protótipo não limita tamanho de linha ou de
saída.

Processos que podem sobrar:

- **Adaptador de função:** o grupo do filho é morto quando o prazo ou o
  cancelamento estoura. Um neto que sobrevive ao término normal do filho não é
  morto; se ele segurar a saída, a execução reprova no prazo.
- **MCP:** o grupo é morto no prazo, no cancelamento e quando o servidor não
  sai em 200 ms no `fechar()`. Se o servidor sai sozinho, o que sobrou do grupo
  continua vivo, inclusive segurando a saída; a leitura é destacada e não trava
  o programa.
- **Em qualquer caso:** processo que sai do grupo com `setsid` escapa do kill, e
  a thread de leitura ou escrita pode ficar presa até o pipe fechar.

## Permissões, cancelamento, credenciais e dados sensíveis

- **Permissões:** o protótipo executa o comando com os privilégios do usuário, sem shell, sandbox ou confirmação. Na primeira versão, cada ambiente deveria declarar programa e argumentos, mostrar o comando antes da primeira execução e não rodar scripts vindos de importações.
- **Cancelamento e prazo:** `Ctrl+C` instala um tratador de SIGINT que grava um atômico; a espera consulta esse estado e o prazo. O prazo é por requisição no MCP (cada `initialize`, cada página de `tools/list` e cada `tools/call`, incluindo a escrita e a espera da resposta) e por execução no adaptador de função (escrita, espera e leitura das saídas juntas). Ao estourar ou cancelar, o grupo do filho é morto com `kill` e o filho é colhido com `wait`. Como o filho fica em grupo próprio, o `Ctrl+C` do terminal chega só ao protótipo, que mata o grupo. Cancelada, a linha de comando sai com 130 e o resumo diz quantos casos não rodaram. Cancelamento cooperativo do MCP (`notifications/cancelled`) não foi tratado e fica a confirmar.
- **Credenciais:** o protótipo não lê cofre, mas o filho herda todas as variáveis de ambiente do processo, inclusive segredos exportados; credenciais não devem entrar nos casos nem em argumentos de linha de comando. Se evoluir, convém reaproveitar as referências `myhttp-secret://` de `crates/myhttp-secrets/src/lib.rs`, resolvidas só na execução e nunca persistidas nos casos.
- **Dados sensíveis:** a linha de comando do protótipo imprime argumentos,
  respostas e erros sem máscara, e herda o stderr do servidor. Antes de qualquer
  uso no produto, a saída precisa passar pelo mascaramento existente
  (`crates/myhttp-runner/src/mask.rs` e `Redactor` de `myhttp-secrets`), e o
  relatório não deve guardar corpos nem credenciais por padrão.

## Escopo sugerido da primeira versão

Se aprovada a inclusão: apenas **dois adaptadores**, ambos locais e explícitos —
MCP por stdio (initialize, `tools/list` com cursor, `tools/call`, erro JSON-RPC
e `isError`) e executável de função que lê `{ferramenta, argumentos}` em JSON e
escreve JSON. Ficam fora: MCP sobre HTTP/SSE, OAuth, amostragem/roots,
interpretadores embutidos de JavaScript/Python, execução paralela e catálogo
automático de ferramentas. Casos continuam sendo arquivos locais editáveis com
argumentos e esperado; prazos e cancelamento matam o processo filho.

## O que HTTP, MCP e funções compartilham de verdade

- **Ambientes:** `Environment` e escopos estão em
  `crates/myhttp-core/src/workspace.rs`; a precedência e a inspeção de variáveis
  estão em `Workspace::inspect` (`crates/myhttp-core/src/request.rs`). A janela
  usa esses dados em `prototypes/desktop/src/environments.rs` e
  `prototypes/desktop/src/inspection.rs`. Hoje MCP e funções ainda não consomem
  esses ambientes; compartilhar exigiria aplicar a mesma resolução antes de
  montar argumentos ou o comando.
- **Casos:** o HTTP já tem `Plan`, `Step`, `Assertion` e `Extraction` em
  `crates/myhttp-runner/src/plan.rs`, dados CSV/JSON em `crates/myhttp-runner/src/data.rs`,
  execução em `crates/myhttp-runner/src/run.rs` e relatório em `report.rs`, além
  de `review` com mascaramento em `crates/myhttp-runner/src/review.rs`. O
  protótipo só compara `esperado` por igualdade JSON; para compartilhar de fato,
  MCP e função deveriam produzir um resultado JSON e reutilizar asserções
  (`json_equals`, `json_contains`, `max_latency` etc.) e o mesmo código de saída.
- **Inspeção:** o transporte HTTP já tem busca, árvore JSON e prévia hexadecimal
  em `crates/myhttp-transport/src/inspect.rs`; o protótipo apenas imprime
  argumentos, resposta, erro e duração em `prototypes/mcp/src/main.rs`. A
  inspeção comum pode reutilizar `json_tree` e o mascaramento, mas essa ligação
  ainda não existe.

## Perguntas ao mantenedor

1. MCP e funções entram na primeira versão ou ficam como protótipo até depois do
   runner HTTP e da interface atuais?
2. Se entrarem, aceita o recorte de adaptadores acima (MCP stdio e executável
   local de função, sem HTTP/SSE/OAuth nem runtime embutido)?
3. A execução de servidor/adaptador deve exigir confirmação explícita do comando
   por ambiente na primeira vez, ou basta o arquivo de casos declarar o comando?

## A confirmar (conhecimento do protocolo, não testado)

O protótipo assumiu, por conhecimento do MCP e não por teste contra servidor
real: mensagens JSON-RPC 2.0 delimitadas por linha no stdio, versão
`2024-11-05` no `initialize`, notificação `notifications/initialized`,
paginação por `nextCursor` em `tools/list`, formato `inputSchema`/`content`/
`isError` em `tools/call` e erros JSON-RPC. Todos esses pontos precisam de
confirmação contra pelo menos um servidor real antes de virar promessa do
produto.
