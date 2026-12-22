# Execução de coleções

O crate `crates/myhttp-runner` (issues `#24` e `#25`) envia uma sequência de requisições, uma por vez, com o preparo do núcleo e o `myhttp-transport`. Ainda não há interface nem comando.

## Plano e revisão

`Plan` é serializável e separado do workspace: etapas na ordem de envio (`request_id`, `assertions`, `extractions`), `environment` (ID; vazio para nenhum, sem considerar o ambiente ativo), `on_error` (`parar`, o padrão, ou `continuar`) e dados opcionais, que não são serializados.

`review` valida o plano sem enviar nada e mostra ordem, ambiente, política, variáveis de cada etapa, linhas de dados e variáveis indefinidas. `run` executa o mesmo plano.

Na prévia, `missing_rows` lista as iterações sem a coluna de uma variável que vem dos dados. Nelas vale a extração ou a variável do workspace; sem nenhuma, `problem` cita as iterações.

## Dados de teste

Cada linha é uma iteração; sem dados, há uma. Os valores têm precedência sobre extrações e variáveis.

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

A comparação JSON é estrita (`1` difere de `"1"` e de `1.0`). Sem asserções, qualquer resposta conta como enviada.

Uma extração (`source` `json` ou `header`, o primeiro valor) define uma variável para as etapas seguintes da mesma iteração. Se falhar, usar a variável depois é erro: não há volta ao valor do workspace nem ao de uma extração anterior. Valores de dados e de respostas entram literalmente, sem expandir `{{ }}` nem `myhttp-secret://`.

## Resultado e cancelamento

O relatório traz, por iteração e etapa, `enviado`, `falhou` (preparo, envio, asserção ou extração) ou `nao_executado`, sem corpos nem URLs. `parar` encerra a execução inteira. Cancelar interrompe o envio atual e impede os próximos, mesmo com `continuar`.

## Mascaramento

Aparecem como `[REDACTED]`: referências resolvidas, credenciais de autenticação, extrações sensíveis e o que tiver nome de credencial (variável, coluna, chave JSON, cabeçalho ou parâmetro). O valor é mascarado em todo o relatório, inclusive quando uma resposta o devolve. Extrações também são tratadas como sensíveis pelo nome, sem precisar marcar. Ao extrair `Set-Cookie`, o valor do cookie também é mascarado sozinho.

A prévia mascara, além do que tem nome de credencial, as variáveis e colunas que formam a credencial de autenticação de qualquer etapa, inclusive herdada ou por cadeia de variáveis.

## Limites

- Não são reconhecidos: segredos literais no corpo, devolvidos em outra codificação ou, quando descobertos só pelo nome, com menos de 4 bytes.
- Uma variável composta (`api_token = "{{prefixo}}abc"`), ou um literal sob nome neutro, só é reconhecida se for em autenticação ou em cabeçalho ou parâmetro de nome sensível. Na prévia, só a autenticação conta.
- Um valor secreto curto ou comum pode mascarar texto que não é segredo. A regra por nome é ampla: `$.author.name` contém `auth` e sai mascarado.
- Objetos extraídos são serializados de novo (ordem e formatação podem mudar) e inteiros além de 64 bits perdem precisão.
- O valor esperado de uma asserção é literal: não aceita `{{variaveis}}`.
- Sem scripts, JUnit, paralelismo ou cookies entre etapas.
- `run` bloqueia e não informa progresso; chame fora da thread da interface e de um runtime assíncrono.
