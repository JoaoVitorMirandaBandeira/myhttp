# Execução de coleções

O crate `crates/myhttp-runner` (issues `#24` e `#25`) envia uma sequência de requisições, uma por vez, com o preparo do núcleo, o `myhttp-transport` e os scripts antes e depois de cada requisição (`myhttp-script`, descritos em [Scripts](#scripts)). O comando `myhttp-engine run` (issue `#26`) o usa no terminal e em CI. A janela também executa coleções e pastas pelo menu **Executar…**, com o mesmo runner e tela de progresso; veja [Executar coleções](guia-janela-rust.md#executar-coleções) no guia da janela.

## Linha de comando

```sh
myhttp-engine --workspace workspace.json inspect --list
myhttp-engine --workspace workspace.json send ID_DA_REQUISICAO --environment Homologação
myhttp-engine --workspace workspace.json run plano.json --environment Homologação --review
myhttp-engine --workspace workspace.json run plano.json --data dados.csv \
  --report-json resultado.json --report-junit resultado.xml
```

- `inspect --list` mostra ID, método e nome das requisições e ID e nome dos ambientes, sem URLs nem valores.
- `send` envia uma requisição, sem asserções. Sem `--environment`, usa o ambiente ativo do workspace.
- `run` executa o plano na ordem das etapas, sem perguntar nada, e roda os scripts das requisições. Para executar uma coleção, liste nas etapas os IDs dela.

`--environment` aceita o ID ou, se nenhum ID coincidir, o nome. Nome repetido, desconhecido ou vazio é erro, para que uma variável de CI não definida não troque o ambiente em silêncio. Em `run`, a opção substitui o `environment` do plano.

`run` e `send` aceitam `--timeout-ms`, `--connect-timeout-ms`, `--max-body-bytes`, `--follow-redirects` e `--max-redirects`. `--data` é um arquivo `.csv` ou `.json`, escolhido pela extensão.

`--review` mostra ambiente, política de erro, iterações, método, URL como está escrita (sem parâmetros sensíveis nem usuário e senha), nomes e origens das variáveis, colunas dos dados e as iterações cuja linha não tem a coluna de uma variável. Não envia nada, não resolve credenciais, não roda scripts e não mostra valores de variáveis. Uma variável que só um script grava aparece como indefinida, e o código é `2`. Não pode ser usado junto com as opções de relatório.

### Códigos de saída de `run`

| Código | Significado |
| --- | --- |
| `0` | Todas as etapas foram enviadas e atendidas; com `--review`, nenhum problema encontrado |
| `1` | Falha de asserção, extração, teste de script, script (antes ou depois), preparo (variável ou credencial ausente) ou envio |
| `2` | Erro de uso, workspace, plano, dados, ambiente ou arquivo de relatório; com `--review`, algum problema encontrado |
| `130` | Cancelado por Ctrl+C |

Nos demais comandos, o erro continua saindo com `1`, e o uso incorreto das opções, com `2`.

O primeiro Ctrl+C cancela o envio ou o script em curso, grava os relatórios e sai com `130`. O segundo encerra na hora, sem relatórios.

### Saídas e relatórios

O stdout traz um resumo por iteração e etapa, com os erros, as verificações e os testes não atendidos e a contagem de testes de cada etapa; erros do próprio comando vão para o stderr.

- `--report-json`: `cancelled` e `iterations[]`, cada uma com `number` e `steps[]` (`request_id`, `name`, `status`, `http_status`, `latency_ms`, `error`, `assertions[]`, `extractions[]`, `script_before` e `script_after`). `status` é `enviado`, `falhou` ou `nao_executado`. As verificações têm `passed` e `message`. Cada script traz `error`, `tests[]` (`name` e `passed`), `tests_truncated`, `logs[]` e `logs_truncated`. `script_before` e `script_after` são `null` quando a requisição não tem script (ou o script só tem espaços) ou, no segundo, quando não houve resposta.
- `--report-junit`: uma `testsuite` por iteração e um `testcase` por etapa. Falha de preparo, de envio ou de script antes do envio é `error`; asserção, extração, teste ou script depois do envio não atendido é `failure`; etapa não executada é `skipped`. Os testes dos scripts vão para `system-out`, com o resultado de cada um, inclusive os que passaram.

Os relatórios existentes são substituídos. O comando recusa, com código `2` e antes de enviar, um destino existente que não seja arquivo regular (como `/dev/null` ou um pipe) ou que seja o workspace, o plano, os dados, o arquivo para onde vai o stdout ou o stderr, ou o outro relatório, mesmo por link. Os arquivos são abertos e esvaziados antes do primeiro envio: um destino sem permissão não gera tráfego, e um processo encerrado à força deixa os relatórios vazios.

### Segredos

Guarde no workspace uma referência, nunca o valor: `myhttp-secret://env/NOME` lê a variável de ambiente `NOME` do processo (indicada para CI), e `myhttp-secret://keyring/ID` lê o cofre do sistema. São as mesmas regras de `send`, descritas em [cofre-credenciais.md](cofre-credenciais.md). Não há opção para passar valores por argumento. As saídas seguem o [mascaramento](#mascaramento) e os [limites](#limites) abaixo.

### Exemplo de CI

Arquivos versionados em `api/` no repositório testado. No `workspace.json`, o ambiente guarda só a referência:

```json
{
  "version": 2,
  "active_environment": "",
  "environments": [
    {
      "id": "ci",
      "name": "CI",
      "variables": {
        "base": "https://api.exemplo.test",
        "token": "myhttp-secret://env/API_TOKEN"
      }
    }
  ],
  "collections": [
    {
      "id": "api",
      "name": "API",
      "variables": {},
      "requests": [
        {
          "id": "criar", "name": "Criar item", "method": "POST", "url": "{{base}}/itens",
          "headers": "", "params": "", "body_type": "JSON", "body": "{\"nome\": \"{{nome}}\"}",
          "auth_type": "Bearer", "auth_name": "", "auth_value": "{{token}}", "folder": ""
        },
        {
          "id": "consultar", "name": "Consultar item", "method": "GET", "url": "{{base}}/itens/{{item}}",
          "headers": "", "params": "", "body_type": "Nenhum", "body": "",
          "auth_type": "Bearer", "auth_name": "", "auth_value": "{{token}}", "folder": ""
        }
      ]
    }
  ]
}
```

`plano.json`:

```json
{
  "environment": "ci",
  "on_error": "parar",
  "steps": [
    {
      "request_id": "criar",
      "assertions": [{ "type": "status", "expected": 201 }],
      "extractions": [{ "variable": "item", "source": { "type": "json", "path": "$.id" } }]
    },
    {
      "request_id": "consultar",
      "assertions": [
        { "type": "status_range", "min": 200, "max": 299 },
        { "type": "json_exists", "path": "$.nome" },
        { "type": "max_latency", "ms": 2000 }
      ]
    }
  ]
}
```

`dados.csv`, com uma iteração por linha:

```csv
nome
Caneta
Caderno
```

`.github/workflows/api.yml`:

```yaml
name: API
on: [push]

jobs:
  colecao:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v4
      - name: Usar Rust estável
        run: rustup toolchain install stable --profile minimal
      - name: Instalar o motor
        run: cargo +stable install --locked --git https://github.com/JoaoVitorMirandaBandeira/myhttp myhttp-engine
      - name: Executar a coleção
        env:
          API_TOKEN: ${{ secrets.API_TOKEN }}
        run: |
          myhttp-engine --workspace api/workspace.json run api/plano.json \
            --data api/dados.csv --environment CI \
            --report-json resultado.json --report-junit resultado.xml
      - name: Publicar relatórios
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: relatorios-api
          path: |
            resultado.json
            resultado.xml
```

## Plano e revisão

`Plan` é serializável e separado do workspace: etapas na ordem de envio (`request_id`, `assertions`, `extractions`), `environment` (ID; vazio para nenhum, sem considerar o ambiente ativo), `on_error` (`parar`, o padrão, ou `continuar`) e dados opcionais, que não são serializados.

`review` valida o plano sem enviar nada e mostra ordem, ambiente, política, variáveis de cada etapa, linhas de dados e variáveis indefinidas. `run` executa o mesmo plano.

Para montar um plano com todas as requisições de uma coleção, ou de uma pasta e das subpastas, use `Plan::from_folder` (caminho da pasta, vazio para a coleção inteira). A ordem é a da árvore da janela: em cada pasta, as subpastas primeiro e depois as requisições. O plano sai sem ambiente e sem dados.

Na prévia, `missing_rows` lista as iterações sem a coluna de uma variável que vem dos dados. Nelas vale a extração ou a variável do workspace; sem nenhuma, `problem` cita as iterações.

No comando, um campo desconhecido no plano é erro: um nome digitado errado deixaria de verificar algo sem avisar. Isso vale também para um campo desconhecido com lista vazia; só `assertions` e `extractions` de uma etapa podem vir vazias. Uma etapa sem `assertions` aceita qualquer status, inclusive 500.

## Dados de teste

Cada linha é uma iteração; sem dados, há uma. Os valores têm precedência sobre extrações, variáveis e o que os scripts gravam em `env`.

- **CSV:** UTF-8, separado por vírgula, com cabeçalho; aceita aspas, `""` e quebras de linha entre aspas. Número errado de colunas é erro que cita a linha.
- **JSON:** lista de objetos. Textos entram sem aspas; números, booleanos, `null`, listas e objetos, como escritos. Uma chave ausente numa linha usa a extração ou a variável do workspace. Chave repetida no mesmo objeto é erro.

Arquivo sem linhas é erro.

## Asserções e extrações

| `type` | Verifica |
| --- | --- |
| `status`, `status_range` | valor exato ou faixa, com os extremos |
| `header_exists`, `header_equals`, `header_contains` | cabeçalho; repetido, basta um valor |
| `json_exists`, `json_equals`, `json_contains` | caminho como `$.itens[0].id`; "contém" vale para trecho de texto, item de lista ou campos de objeto |
| `max_latency` | tempo total da troca |

A comparação JSON é estrita (`1` difere de `"1"` e de `1.0`). Sem asserções, qualquer resposta conta como enviada, desde que nenhum teste de script falhe.

Uma extração (`source` `json` ou `header`, o primeiro valor) define uma variável para as etapas seguintes da mesma iteração. Se falhar, usar a variável depois é erro: não há volta ao valor do workspace nem ao de uma extração anterior. Valores de dados e de respostas entram literalmente, sem expandir `{{ }}` nem `myhttp-secret://`; isso não vale para o que um script copia para `env`, que é tratado como variável do ambiente (veja [Scripts](#scripts)).

## Scripts

Cada requisição pode ter um script antes do envio e um depois da resposta, com as regras da janela. Script só com espaços não roda.

- **Antes do envio** vê `req` (método, URL com a consulta ativa, cabeçalhos ativos e corpo como texto ou JSON) e `env`. Os parâmetros entram na URL codificados, como o envio os codifica; um parâmetro que o script não mudou volta a ser a linha do arquivo, e o que ele acrescenta fica na URL como escreveu. Uma mudança em `req` vale para o envio desta etapa. Método inválido e erro do script impedem o envio: a etapa falha, e as gravações de `env` desse script são descartadas.
- **Depois da resposta** vê também `res` (status, cabeçalhos, texto e tempo). Só roda se houve resposta. Uma falha dele não desfaz o envio, e as gravações feitas antes do erro valem.
- **`env`** é o que a requisição vê, pela precedência: requisição, ambiente, pastas e coleção; por cima vêm as extrações e os dados da iteração. Gravar em `env` vale para as etapas e iterações seguintes desta execução, e para o envio desta etapa quando a gravação é antes do envio. Requisição, extração e dados continuam vencendo. Um valor gravado é variável do ambiente: expande `{{ }}` como as demais, e não pode ser referência de segredo.
- **Sem ambiente no plano**, gravar em `env` é erro do script, com a mesma mensagem da janela. Antes do envio, isso impede o envio da etapa.
- **`teste`** que não passa marca a etapa como `falhou`, mas não impede o envio.
- **Registros** (`console.log`) entram no relatório, mascarados.
- **Cancelamento** interrompe o script em curso e impede os próximos.
- **Nada é gravado** no workspace nem no cofre: os valores de `env` existem só nesta execução.
- **Mascaramento:** valores lidos, gravados ou descartados de variáveis sensíveis saem como `[REDACTED]` em todo o relatório. Sensível é a variável cujo nome é sensível, a que começou como referência do cofre e a marcada como secreta no ambiente. O valor literal de uma variável marcada como secreta é mascarado em todo o relatório, como na janela.
- **Limites:** 5 segundos e 32 MiB por script. Até 100 testes e 100 registros por script, cada texto até 4 KB; no relatório, registros e nomes de teste saem com até 500 caracteres. Testes além do limite marcam a etapa como `falhou`.
- **Escopo:** o `--review` não roda scripts, e `send` continua sem executá-los.

## Resultado e cancelamento

O relatório traz, por iteração e etapa, `enviado`, `falhou` (preparo, envio, asserção, extração, teste ou script) ou `nao_executado`, sem corpos nem URLs. `parar` encerra a execução inteira. Cancelar interrompe o envio ou o script em curso e impede os próximos, mesmo com `continuar`.

## Mascaramento

Aparecem como `[REDACTED]`: referências resolvidas, credenciais de autenticação, extrações sensíveis e o que tiver nome de credencial (variável, coluna, chave JSON, cabeçalho ou parâmetro). O valor é mascarado em todo o relatório, inclusive quando uma resposta o devolve. Extrações também são tratadas como sensíveis pelo nome, sem precisar marcar. Ao extrair `Set-Cookie`, o valor do cookie também é mascarado sozinho.

A prévia mascara, além do que tem nome de credencial, as variáveis e colunas que formam a credencial de autenticação de qualquer etapa, inclusive herdada ou por cadeia de variáveis.

## Limites

- Não são reconhecidos: segredos literais no corpo, devolvidos em outra codificação ou, quando descobertos só pelo nome, com menos de 4 bytes.
- Uma variável composta (`api_token = "{{prefixo}}abc"`), ou um literal sob nome neutro, só é reconhecida se for em autenticação ou em cabeçalho ou parâmetro de nome sensível. Na prévia, só a autenticação conta.
- Um valor secreto curto ou comum pode mascarar texto que não é segredo. A regra por nome é ampla: `$.author.name` contém `auth` e sai mascarado.
- Objetos extraídos são serializados de novo (ordem e formatação podem mudar) e inteiros além de 64 bits perdem precisão.
- O valor esperado de uma asserção é literal: não aceita `{{variaveis}}`.
- Sem paralelismo. A linha de comando não guarda cookies entre etapas; a janela envia com os cookies da aba **Rede**, e as etapas compartilham esses cookies.
- `run` bloqueia e a linha de comando não mostra progresso ao vivo; chame fora da thread da interface e de um runtime assíncrono. `run_with_progress` avisa o início e o fim de cada etapa executada, só com posição, status, status HTTP, duração e contagem de testes, sem textos.
- Um script não consegue `async`/`await` nem promessas: falha se deixar uma pendente.
- O comando trata Ctrl+C (`SIGINT`), não `SIGTERM`.
