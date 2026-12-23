# Scripts pré e pós-requisição (issue #28, P3-01)

**Recomendação:** não executar scripts agora. Manter o aviso de scripts na importação e melhorá-lo para separar pré e pós-requisição. Documentar a conversão manual para o formato declarativo e ampliar o declarativo quando uma coleção real mostrar uma lacuna. Um motor de script embutido fica para quando houver demanda medida. Não há dados de demanda hoje.

Documento de decisão: nenhum código foi alterado e nenhum teste foi executado. Tudo foi verificado por leitura do código. Itens marcados "a confirmar" vêm do meu conhecimento e não foram checados em fonte.

## Fatos e suposições

- **Fato:** só o mantenedor usa o myhttp hoje (informado na tarefa). O repositório não tem dados de uso. As fixtures com scripts são sintéticas (`crates/myhttp-core/tests/fixtures/postman-colecao.json:14`, `SCRIPT-colecao()`).
- **Fato:** a validação com 3 a 5 usuários (P1-11) não tem resultado registrado (`docs/pesquisa-de-mercado.md:34`). A caixa de P2-02 está desmarcada, mas as asserções já existem (`crates/myhttp-runner/src/check.rs`). Por isso as caixas do backlog não servem como status.
- **Suposição:** usuários de Postman e Insomnia usam scripts em parte das coleções. Não há dado que confirme nem que refute isso.

## O que o myhttp faz hoje

- **Postman:** em coleções e pastas, código de `event` gera o aviso "Scripts não são importados nem executados" e não é guardado (`crates/myhttp-core/src/import.rs`, `read_group_scope`). Em requisições, o código de `prerequest` e `test` vai para `script_before` e `script_after` comentado, linha a linha com `//`, e o aviso "Scripts importados desativados, como comentário" pede a reescrita. `event` vazio ou desativado não gera aviso.
- **Insomnia:** `preRequestScript` e `afterResponseScript` da requisição seguem o mesmo caminho, comentados (`crates/myhttp-core/src/insomnia.rs`). Em pastas, só o aviso. Texto só de espaços não conta.
- **Exportação para Insomnia:** requisição com script sai com o aviso `ExportLoss::Scripts`, porque o myhttp ainda não exporta scripts.
- **Nos dois importadores** o aviso não diz se o script é pré ou pós-requisição.
- **Janela:** a confirmação de importação mostra os avisos (`prototypes/desktop/src/import.rs:311`). Só parte deles é desenhada; o resto é contado (`:15`). Não executa nada.
- **Execução:** asserções e extrações existem só em `myhttp-engine run` (`docs/execucao-de-colecoes.md:3, 16-17`). `send` não tem asserções. O plano é um arquivo separado do workspace (`crates/myhttp-runner/src/plan.rs:12-24`) e a importação não o gera. Hoje a conversão é manual.
- **Variáveis dinâmicas do Postman** (`{{$guid}}`, `{{$timestamp}}`): não há ocorrência de `$guid`, `$timestamp`, `$randomInt`, `$isoTimestamp` ou `$uuid` em `crates/`. A regex `VARIABLE` (`crates/myhttp-core/src/request.rs:19-20`) aceita `$` no nome, então `{{$guid}}` é procurada como variável comum. Sem valor, cai em `PrepareError::Undefined` (`request.rs:348-351`) e a requisição não é enviada. Não testei esse caso com uma requisição real.
- **Runner:** não tem scripts, paralelismo nem cookies entre etapas (`docs/execucao-de-colecoes.md:204`).

## Demanda: como medir (não medida)

Não há resultado. O método abaixo não exige telemetria:

1. Em cada importação local, contar os itens com script, separando pré e pós. Hoje o aviso não separa; isso é uma mudança pequena no importador, não feita aqui.
2. Com as coleções reais dos participantes do P1-11, classificar cada script:
   - asserção de status, JSON, cabeçalho ou latência: cabe no declarativo;
   - valor extraído para uma etapa seguinte: já cabe, com escopo por iteração;
   - valor calculado (assinatura, timestamp), alteração da requisição depois do preparo ou acesso a outras requisições: não cabe;
   - outro.
3. Reabrir a decisão se a maior parte dos scripts reais cair em "não cabe" e isso bloquear a migração. O limiar é do mantenedor.

## Inventário de APIs (de memória, a confirmar)

| Grupo | Exemplos | Hoje no myhttp | Permissão necessária |
| --- | --- | --- | --- |
| Resposta | `pm.response.code`, `.json()`, `.text()`, `.headers.get()`, `.responseTime` | Status, JSON, cabeçalho e latência (`crates/myhttp-runner/src/check.rs:43-88`). Corpo como texto, não | Leitura da resposta, já existe |
| Asserções | `pm.test`, `pm.expect` | Parcial, pelos tipos existentes | Nenhuma extra |
| Variáveis | `pm.environment.set`, `pm.collectionVariables` | Extração por iteração (`crates/myhttp-runner/src/run.rs:174-177`); não grava no ambiente | Gravar no workspace exige regra de persistência |
| Encadeamento | `pm.sendRequest` de login, usado antes da requisição principal | Pode virar uma etapa anterior com extração (`execucao-de-colecoes.md:185`). `sendRequest` ad hoc, não | Tráfego fora do plano, que `--review` não mostra |
| Alterar requisição | `pm.request.headers.add`, `pm.request.url` | Não | Mudar o pedido depois do preparo |
| Criptografia | `CryptoJS`, HMAC | Não | Acesso a segredos em memória |
| Cookies | `pm.cookies` | Não. O runner não os passa entre etapas (`execucao-de-colecoes.md:204`) | Estado de sessão compartilhado |
| Fluxo | `postman.setNextRequest` | Não: o plano é linear, com `parar` ou `continuar` (`plan.rs:26-34`) | Ordem decidida durante a execução |
| Dados | `pm.iterationData` | Sim, por `--data` (`execucao-de-colecoes.md:167`) | Nenhuma |

Manutenção: a superfície `pm.*` é proprietária, e cada mudança do Postman exigiria ajuste (a confirmar). As APIs de script do Insomnia não foram inventariadas; o inventário cobre só o Postman.

## Isolamento antes de qualquer execução

- **Ameaça central:** o script de uma coleção importada é código de terceiros, executado na máquina de quem importou. Qualquer capacidade dada ao script vale para esse código.
- **Arquivos:** o transporte abre o caminho de upload como escrito, relativo ao diretório de execução (`crates/myhttp-transport/src/upload.rs:348-351`; `docs/arquitetura-rust.md:73`). Um script que lesse arquivos, ou que alterasse o caminho de upload, enviaria um arquivo local mesmo sem API de arquivos. Exige sandbox sem sistema de arquivos.
- **Processos:** em `crates/*/src` não há `std::process::Command` nem `tokio::process`. Os `Command::new` de `crates/myhttp-engine/src/main.rs` são do clap. Um script não deve ganhar essa capacidade; se houver motor, ela precisa ser negada explicitamente.
- **Rede:** o transporte tem proxy explícito, certificados e jar de cookies (`crates/myhttp-transport/src/config.rs:102, 166-167`). Um `sendRequest` contornaria a prévia do `--review`. Exige passar pelo transporte com as mesmas regras, ou não permitir.
- **Credenciais:** as referências são resolvidas no preparo (`crates/myhttp-core/src/request.rs:336-338`). Se um script lê um token, ele tem o valor em memória. O mascaramento cobre as saídas do relatório, não outras codificações (`docs/execucao-de-colecoes.md:199`). Um `console.log` ou uma gravação em arquivo vazaria o valor. Exige ausência de saída livre.
- **Referências em variáveis:** respostas e dados entram literalmente, sem expandir `myhttp-secret://` (`execucao-de-colecoes.md:185`). Variáveis criadas por script precisariam da mesma regra. Senão, um script poderia gravar `myhttp-secret://env/...` num valor que a expansão resolve depois (`request.rs:336-359`), lendo o ambiente ou o cofre.
- **Tempo e memória:** o transporte tem limites padrão de 30 s no total e 16 MiB no corpo (`config.rs:9-13`), configuráveis. Nada disso limita um laço dentro do script. Exige limite próprio do motor, e o Ctrl+C (`execucao-de-colecoes.md:36`) precisa chegar ao script.

## Exemplos: script comum e equivalente declarativo

A sintaxe do plano está conferida em `crates/myhttp-runner/src/plan.rs:59-103` e nos testes do engine (`crates/myhttp-engine/tests/run.rs:168, 224-225`). Os trechos do Postman são padrões comuns, de memória (a confirmar). Nenhum foi executado.

1. **Status.** Postman: `pm.test("criado", () => pm.response.to.have.status(201));`
   → `{"type": "status", "expected": 201}`
2. **Campo JSON.** Postman: `pm.expect(pm.response.json().nome).to.eql("Caneta")`
   → `{"type": "json_equals", "path": "$.nome", "value": "Caneta"}`. A comparação é estrita (`execucao-de-colecoes.md:183`): `1` não é igual a `1.0` nem a `"1"`. Em JavaScript, `1` e `1.0` são o mesmo número, então a diferença aparece na migração. O `eql` do Postman pode diferir (a confirmar).
3. **Latência.** Postman: `pm.expect(pm.response.responseTime).to.be.below(2000)`
   → `{"type": "max_latency", "ms": 2000}`. Aqui o limite é `<=` (`check.rs:81`), e o tempo medido é o total da troca. Não é estritamente menor.
4. **Guardar um id.** Postman: `pm.environment.set("item", pm.response.json().id)`
   → extração na etapa: `{"variable": "item", "source": {"type": "json", "path": "$.id"}}`. Diferenças: vale só na mesma iteração, não grava no ambiente, e valor nulo ou ausente falha a etapa (`check.rs:220`; `run.rs:174-177`).
5. **Cabeçalho.** Postman: `pm.expect(pm.response.headers.get("Content-Type")).to.include("application/json")`
   → `{"type": "header_contains", "name": "Content-Type", "value": "application/json"}`. Com cabeçalho repetido, basta um dos valores (`check.rs:102-112`).

Sem equivalente:

- **Corpo como texto:** `pm.expect(pm.response.text()).to.include("ok")`. `json_contains` exige corpo JSON; sem ele a verificação falha (`check.rs:143-148`). É a candidata mais barata a ampliar o declarativo. Isso é suposição: não há dado de quantas coleções a usam.
- **Valor calculado:** `pm.request.headers.add({key: "X-Assinatura", value: ...})` ou um timestamp gerado na hora. Não há equivalente. Um cabeçalho fixo ou com `{{variável}}` já pode ser escrito na requisição; o que não cabe é o valor calculado.

## Opções comparadas

| Opção | O que entrega | Faixa | Manutenção | Motivo |
| --- | --- | --- | --- | --- |
| A. Não executar; melhorar o aviso | Aviso separado por pré e pós; guia de conversão manual | Pequeno | Baixa | Mudanças no importador e na documentação |
| B. Ampliar o declarativo | Asserção de corpo como texto e outras lacunas que uma coleção real mostrar; depois, plano gerado a partir da coleção | Pequeno (um tipo) a médio (plano gerado) | Baixa a média | Um tipo novo em `plan.rs` e `check.rs`. O plano gerado toca a importação e os IDs novos (`docs/arquitetura-rust.md:80`) |
| C. Embutir um motor de script | Executar `pm.*` numa sandbox | Grande | Alta: motor de terceiros, compatibilidade com API proprietária e revisão de segurança a cada versão (a confirmar) | Escolha do motor, subconjunto da API, isolamento dos recursos acima, saída mascarada, limites de tempo e memória, pacote e CI |

**Recomendação:** A agora. B quando uma coleção real mostrar a lacuna. C só com a demanda medida pelo método da seção anterior.

Existem motores de JavaScript em Rust e bindings para motores em C (a confirmar). Não avaliei licença, tamanho nem manutenção.

**Custo de manutenção:** o workspace declara 24 dependências (`Cargo.toml:10-33`). Um motor de script acrescentaria uma dependência grande e a compatibilidade com uma API que muda (a confirmar).

## Critérios da issue

| Critério | Onde o documento atende |
| --- | --- |
| Medir a demanda por scripts, incluindo coleções importadas | **Não atendido:** a demanda não foi medida. A seção "Demanda" traz só o método |
| Inventariar APIs, modelo de permissões e custo de manutenção | "Inventário de APIs" e "Opções comparadas" (manutenção) |
| Avaliar isolamento de arquivos, processos, rede e credenciais | "Isolamento antes de qualquer execução" (por leitura, sem execução) |
| Registrar a decisão de escopo e os exemplos que o declarativo já cobre | "Recomendação", "Exemplos" e "Opções comparadas" |

## Perguntas para o mantenedor

1. Você tem coleções suas com scripts? Quantas, e de que tipo, sem os valores? Isso calibra o passo 2 da demanda.
2. Algum fluxo seu depende de um valor calculado (assinatura, timestamp) que o plano não consegue produzir? Se sim, esse caso conta como evidência para reavaliar a opção C.
3. Quer que o P1-11 pergunte sobre scripts antes de qualquer decisão de execução?
