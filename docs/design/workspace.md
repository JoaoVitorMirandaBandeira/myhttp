# Especificação de design: área de trabalho

Este documento descreve a nova área de trabalho do myhttp. Ele serve de base para implementá-la no protótipo GPUI em `prototypes/desktop`. O layout segue as convenções de clientes HTTP como o Postman, com barra lateral de coleções, abas de requisições, barra de URL, editor e resposta. A identidade visual é a do myhttp: tema escuro com o lilás e o menta do ícone.

A referência visual e de comportamento é o protótipo clicável [`prototipo-workspace.dc.html`](prototipo-workspace.dc.html), cuja versão aprovada também está no canvas [myhttp — layout estilo Postman](https://claude.ai/artifact/J9WQ5jbRh85DtPNz3u5Khm). Em caso de dúvida, o comportamento do protótipo prevalece sobre a descrição em texto, exceto onde esta especificação diz que algo é só simulação. O arquivo HTML roda apenas no canvas, porque depende do runtime dele. No repositório, leia-o como código de referência: o markup descreve a estrutura e os estilos, e a lógica fica na classe `Component`, no fim do arquivo.

Itens relacionados no backlog: P0-04, P0-05, P0-06, P0-07, P0-10, P1-05, P1-08 e P1-09.

## Objetivos

- Reduzir a poluição visual da janela atual. Cada região tem uma função, e o lilás marca apenas a ação principal e o item selecionado.
- Aproximar o layout do que usuários do Postman já conhecem, para que a troca de ferramenta não exija aprendizado.
- Deixar o ambiente ativo e a resolução de variáveis sempre visíveis antes do envio.

O que muda em relação ao protótipo GPUI atual:

- O painel **Inspetor** à direita sai. Suas informações passam para o seletor de ambiente, a espiada de variáveis, a prévia de autorização e o aviso de 401/403.
- A edição de ambientes deixa de ser um JSON e passa a ser uma tabela, aberta numa aba própria.
- O tema claro atual dá lugar ao tema escuro descrito abaixo. O tema claro fica pendente (veja [Pendências](#pendências)).

## Tokens

Defina os tokens como constantes em um módulo `theme.rs` e substitua as constantes `BACKGROUND`, `SIDEBAR` e demais do início de `main.rs`.

### Cores

| Token | Hex | Uso |
| --- | --- | --- |
| `BG_APP` | `#12141C` | Fundo da área principal e da aba ativa |
| `BG_CHROME` | `#0D0F15` | Barra superior, trilho de navegação e rodapé |
| `BG_TABSTRIP` | `#0F1118` | Faixa das abas abertas |
| `BG_SIDEBAR` | `#161923` | Barra lateral e cabeçalho das tabelas |
| `BG_FIELD` | `#171A24` | Barra de URL, textareas |
| `BG_INPUT` | `#1A1D28` | Busca, seletor de ambiente, alternador Formatado/Original |
| `BG_RAISED` | `#1D2030` | Menus, popovers, campos de formulário, célula em foco |
| `BG_ROW_HOVER` | `#1B1E2B` | Linha de tabela sob o ponteiro |
| `BG_SELECTED` | `#252842` | Item selecionado na árvore, destaque de variável resolvida |
| `BG_RAIL_SELECTED` | `#22253A` | Item ativo do trilho |
| `BG_SEGMENT_ON` | `#2A2E40` | Segmento ativo, botão Cancelar |
| `BORDER` | `#252936` | Divisórias e bordas de tabela |
| `BORDER_INPUT` | `#262A37` | Borda de campos sobre `BG_INPUT` |
| `BORDER_STRONG` | `#343949` | Barra de URL, botões com contorno, menus |
| `TEXT` | `#E6E7EE` | Texto principal |
| `TEXT_SECONDARY` | `#C9CBD8` | Itens não selecionados da árvore |
| `TEXT_MUTED` | `#9A9DB0` | Rótulos, abas inativas, metadados |
| `TEXT_SUBTLE` | `#6E7287` | Contadores, números de linha, separadores `/`, placeholders |
| `ACCENT` | `#9B98F8` | Botão Enviar, sublinhado de aba ativa, ponto de alteração, checkbox e radio |
| `ACCENT_TEXT` | `#B4B2FF` | Links, nomes de variável, chaves JSON |
| `ACCENT_TEXT_STRONG` | `#D6D5FF` | Texto do item ativo do trilho |
| `ON_ACCENT` | `#12141C` | Texto sobre `ACCENT` |
| `SUCCESS` | `#5EE3BB` | Método GET, status 2xx, ambiente ativo, strings JSON |
| `SUCCESS_BG` | `#163A33` | Fundo do selo de status 2xx e do selo "Ambiente ativo" |
| `DANGER` | `#FF9B9B` | Método DELETE, status 4xx/5xx, variável ausente, erros |
| `DANGER_BG` | `#3D1D26` | Fundo do selo 4xx/5xx e de variável ausente |
| `DANGER_BANNER_BG` | `#2A1B22` | Fundo do aviso 401/403 |
| `DANGER_BANNER_BORDER` | `#5A2A38` | Borda do aviso 401/403 e de seus botões |
| `DANGER_BANNER_TEXT` | `#FFC2CC` | Texto dos botões do aviso |
| `WARNING` | `#F5B65C` | Método POST, números JSON, indicador "Enviando…" |

Cores dos métodos: GET `#5EE3BB`, POST `#F5B65C`, PUT `#8FB8FF`, PATCH `#D0A8FF`, DELETE `#FF9B9B`. Na árvore e nas abas, DELETE aparece abreviado como `DEL`. Na barra de URL ele aparece por extenso.

Sombra de menus e popovers: deslocamento vertical de 12 px, desfoque de 32 px, preto a 45%.

### Tipografia

- Interface: Inter, com `system-ui` como reserva. Pesos 400, 500 e 600.
- Código, URL, métodos e tabelas de chave/valor: JetBrains Mono, com a fonte monoespaçada do sistema como reserva. Pesos 400, 500 e 600.

Se as fontes não forem empacotadas, use a fonte do sistema e a monoespaçada do sistema. As medidas abaixo continuam valendo.

| Uso | Tamanho | Peso |
| --- | --- | --- |
| Texto base | 13 px | 400 |
| Nome da requisição, nome do app | 14 px | 600 |
| Nome do ambiente no editor | 18 px | 600 |
| Corpo da resposta, textareas | 12,5 px, altura de linha 20 px | 400 |
| Rótulos do trilho, selos, contadores, atalhos | 11 a 12 px | 400 a 500 |
| Método na árvore e nas abas | 10 px mono | 600 |

### Espaçamento e raio

- Escala: 2, 4, 6, 8, 10, 12, 16, 20 e 24 px. A margem horizontal da área principal é 20 px.
- Raios: 4 px em selos e segmentos internos, 6 px em botões e campos pequenos, 8 px em barra de URL, botão Enviar, tabelas, menus e popovers. Pílulas usam raio total.

## Estrutura da janela

Janela de referência: 1440 × 900. Largura mínima de conteúdo: 1180 px (abaixo disso, ver [Pendências](#pendências)).

```
┌────────────────────────────── Barra superior 48 ──────────────────────────────┐
├─────┬──────────────┬──────────────────────────────────────────────────────────┤
│Tri- │ Barra        │ Abas abertas 40                         │ Ambiente │ 👁 │
│lho  │ lateral      ├──────────────────────────────────────────────────────────┤
│ 72  │ 272          │ Caminho + nome + Salvar 48                               │
│     │              │ Método │ URL                               │ Enviar  52  │
│     │              ├──────────────────────────────────────────────────────────┤
│     │              │ Painel da requisição (abas + conteúdo)                   │
│     │              ├──────────────────── divisor ──────────────────────────────┤
│     │              │ Painel da resposta                                       │
├─────┴──────────────┴──────────────────────────────────────────────────────────┤
│ Rodapé 28                                                                      │
└────────────────────────────────────────────────────────────────────────────────┘
```

Todas as divisórias têm 1 px em `BORDER`.

### Barra superior (48 px, `BG_CHROME`)

- À esquerda, numa coluna de 300 px: ícone do app em 22 px, "myhttp" em 14/600, um `/` em `TEXT_SUBTLE` e o nome do workspace em `TEXT_SECONDARY`.
- No centro, o campo de busca: 420 × 32, raio 8, `BG_INPUT` com borda `BORDER_INPUT`, ícone de lupa, placeholder "Buscar requisições" e a dica `Ctrl K` num selo mono de 11 px sobre `BORDER`.
  - Digitar filtra a árvore por nome, sem diferenciar maiúsculas, e muda a barra lateral para Coleções.
  - Pastas sem resultado somem e as que têm resultado aparecem expandidas.
  - Sem nenhum resultado, a árvore mostra "Nenhuma requisição encontrada.".
  - `Ctrl+K` foca o campo.
- À direita, uma coluna vazia de 300 px que mantém a busca centralizada e fica reservada para ações futuras, como as configurações.

### Trilho de navegação (72 px, `BG_CHROME`)

Três botões de 60 px de largura, empilhados com 4 px de espaço e 8 px de margem superior: **Coleções**, **Ambientes** e **Histórico**. Cada um tem ícone de 18 px sobre um rótulo de 11 px e raio 8. O ativo usa fundo `BG_RAIL_SELECTED` e texto `ACCENT_TEXT_STRONG`; os inativos, texto `TEXT_MUTED`. O botão escolhe o conteúdo da barra lateral.

### Barra lateral (272 px, `BG_SIDEBAR`)

O cabeçalho tem 44 px, com o título da seção em 600 e um botão **+** de 28 × 28 à direita. O conteúdo rola dentro da barra.

**Coleções**

- **+** cria uma requisição "Nova requisição" na pasta "Sem pasta" da coleção e a abre numa aba.
- A árvore tem três níveis. A coleção (ex.: "Demo API") fica em peso 500. As pastas têm recuo de 26 px e as requisições, de 44 px. Coleção e pastas têm uma seta de 12 px que gira −90° quando recolhidas, e clicar nelas alterna o estado.
- Cada requisição tem o método numa coluna mono de 34 px na cor do método, seguido do nome. A requisição da aba ativa recebe fundo `BG_SELECTED` com texto `TEXT`; as demais ficam em `TEXT_SECONDARY`. Clicar abre a requisição numa aba ou ativa a aba já aberta.
- A pasta "Sem pasta" aparece só quando contém alguma requisição.

**Ambientes**

- **+** cria "Novo ambiente" com uma variável `baseUrl` vazia e o abre numa aba.
- Cada linha tem um ponto de 8 px (`SUCCESS` se o ambiente está ativo, `BORDER_STRONG` se não), o nome e, à direita, "ativo" ou "N variáveis" em 11 px. Clicar abre o editor do ambiente numa aba.
- Abaixo da lista vai o texto de ajuda: "O ambiente ativo resolve as variáveis `{{nome}}` na URL, nos cabeçalhos, no corpo e na autenticação."

**Histórico**

- Sem **+**. Lista os envios reais, do mais recente ao mais antigo; a simulação não é registrada.
- No topo: filtros por coleção, método e status (2xx a 5xx e falha), a retenção (quantidade e idade) e **Apagar tudo**. Apagar tudo e reduzir a retenção pedem confirmação.
- Cada item mostra método, nome e status (ou a categoria da falha), a URL limpa e, por fim, momento, duração e ambiente. O **×** ao lado apaga só aquele item.
- Clicar abre uma cópia em aba nova, para revisão, sem enviar nem alterar a original. A aba avisa o que ficou de fora e se o ambiente ativo é outro.
- O histórico não grava corpos, credenciais nem valores de variáveis secretas.

### Abas abertas (40 px, `BG_TABSTRIP`)

- Cada aba tem largura de 150 a 220 px, borda direita e borda superior de 2 px.
  - **Ativa:** borda superior `ACCENT`, fundo `BG_APP` e texto `TEXT`.
  - **Inativa:** borda superior transparente e texto `TEXT_MUTED`.
- O conteúdo da aba de requisição é o método mono de 10 px, o nome com reticências, o ponto de alteração (6 px, `ACCENT`, só com alterações não salvas) e o botão **×** de 22 × 22.
- A aba de ambiente mostra `ENV` em `TEXT_MUTED` no lugar do método.
- A faixa rola na horizontal quando as abas não cabem. Logo após a última aba vem o botão **+** de 40 px, que cria um rascunho.
- Fechar a aba ativa ativa a vizinha da mesma posição ou, se não houver, a anterior. Com todas as abas fechadas, aparece o estado vazio: "Nenhuma requisição aberta", "Escolha uma requisição na barra lateral ou crie uma nova." e o botão primário **Nova requisição**.
- Fechar uma aba com alterações não salvas não descarta o rascunho. Ele continua em memória e volta ao reabrir. A confirmação de descarte fica para P0-06.

**Seletor de ambiente**, à direita da faixa, separado por uma borda esquerda:

- O botão tem largura mínima de 150 px e altura de 28 px, com ponto de 8 px (`SUCCESS` com ambiente ativo, `TEXT_SUBTLE` sem), o nome do ambiente ou "Sem ambiente" e uma seta.
- Abre um menu de 220 px, com raio 8, fundo `BG_RAISED`, borda `BORDER_STRONG` e sombra. O menu contém "Sem ambiente", um item por ambiente (marca ✓ em `ACCENT` no ativo), uma divisória e **Gerenciar ambientes**, que muda a barra lateral para Ambientes e abre o editor do ambiente ativo.
- Escolher um item fecha o menu. `Esc` e clique fora também fecham.

**Espiada de variáveis**: botão de olho de 28 × 28 ao lado do seletor.

- Abre um popover de 340 px com o nome do ambiente ativo e o link **Editar**, que abre o editor.
- Abaixo, uma linha por variável ativa: nome em `ACCENT_TEXT` numa coluna de 120 px e valor em `TEXT_SECONDARY`. Valores secretos aparecem como `••••••••` e valores vazios como "(vazio)".
- Sem ambiente: "Nenhum ambiente ativo. As variáveis não serão resolvidas.". Ambiente sem variáveis ativas: "Este ambiente não tem variáveis ativas.".
- O menu e o popover são exclusivos: abrir um fecha o outro.

### Cabeçalho da requisição (48 px)

- O caminho "Coleção / Pasta" aparece em `TEXT_MUTED`, ou "Rascunho" quando a requisição não está numa coleção, seguido de `/` em `TEXT_SUBTLE`.
- O nome da requisição é um campo editável de 14/600, sem borda aparente e com 280 px de largura.
- À direita fica o botão **Salvar**, de 30 px de altura, com contorno `BORDER_STRONG` e ícone de disquete.
  - Com alterações, mostra "Salvar" em `TEXT`. Sem alterações, mostra "Salvo" em `TEXT_MUTED`.
  - Salvar limpa o indicador de alteração. Um rascunho salvo entra na coleção em "Sem pasta" e o caminho passa a "Demo API / Sem pasta".
  - `Ctrl+S` salva.

### Barra de URL

- Ocupa uma linha com 8 px entre os itens e 12 px de margem inferior.
- O grupo de campos tem 40 px de altura, raio 8, borda `BORDER_STRONG` e fundo `BG_FIELD`.
  - **Seletor de método:** 104 px, mono 600 na cor do método e borda à direita. As opções são GET, POST, PUT, PATCH e DELETE. Verbos personalizados ficam para P0-05.
  - **URL:** campo mono de 13 px. Cada `{{variável}}` ganha fundo com raio de 3 px: em `ACCENT_TEXT` sobre `BG_SELECTED` quando existe no ambiente ativo, em `DANGER` sobre `DANGER_BG` quando não existe. Passar o ponteiro sobre a URL mostra a URL resolvida numa dica.
  - Na implementação, o destaque fica no próprio editor (por exemplo, `InputState` com realce ou um elemento de texto estilizado). O protótipo HTML usa uma camada sobreposta só porque o HTML não tem essa opção.
- **Enviar:** 40 px de altura, largura mínima de 112 px, raio 8, fundo `ACCENT`, texto `ON_ACCENT` em 600.
  - Durante o envio, o botão mostra **Cancelar** em fundo `BG_SEGMENT_ON` com texto `TEXT`.
  - `Enter` na URL e `Ctrl+Enter` em qualquer ponto da requisição enviam.
- Quando falta alguma variável, aparece abaixo da barra, em `DANGER` de 12 px: `Não definida em "<ambiente>": {{a}}, {{b}}`.

### Painel da requisição

As abas ficam numa linha com 20 px de espaço, borda superior e inferior, e cada aba tem 10 px de padding vertical. A aba ativa tem sublinhado de 2 px em `ACCENT` e texto `TEXT`; as inativas, texto `TEXT_MUTED`. As abas são:

- **Params (n)** e **Cabeçalhos (n)**, onde n conta as linhas ativas com chave, em `TEXT_SUBTLE`.
- **Autorização** e **Corpo**.

O conteúdo tem padding de 12/20/16 px e rola dentro do painel. A aba escolhida fica guardada em cada requisição.

**Tabela de pares** (Params e Cabeçalhos)

- Acima da tabela vão o título à esquerda ("Query params" ou "Cabeçalhos", em `TEXT_MUTED`) e uma dica à direita, em 12 px `TEXT_SUBTLE`. A dica é "Sincronizado com a URL" em Params e "Aceita `{{variáveis}}`" em Cabeçalhos. Mantenha também a ação **Edição em lote** do protótipo atual, como link nessa mesma linha.
- A tabela tem borda `BORDER` e raio 8. As colunas são: checkbox (40 px), Chave (1fr), Valor (1fr), Descrição (1.2fr) e remover (40 px). O cabeçalho usa fundo `BG_SIDEBAR`, 12 px e `TEXT_MUTED`.
- As células são campos sem borda, com divisória à esquerda e padding de 8/12. Chave e Valor são mono. A célula em foco recebe fundo `BG_RAISED` e a linha sob o ponteiro, `BG_ROW_HOVER`. Uma linha desativada fica com 50% de opacidade.
- Abaixo da tabela fica o link **+ Adicionar parâmetro** ou **+ Adicionar cabeçalho**, em `ACCENT_TEXT`.
- Sincronia entre Params e URL:
  - Editar a URL relê a query string. As linhas ativas são substituídas na ordem, preservando a descrição pela posição, e as linhas desativadas ficam no fim.
  - Editar, ativar, desativar ou remover um parâmetro reescreve a query da URL só com as linhas ativas que têm chave, no formato `chave=valor`, ou `chave` quando o valor está vazio.
  - A sincronia não decodifica nem codifica caracteres.

**Autorização**

- Duas colunas, com 200 px para o tipo e o restante para o token, até 760 px no total.
- **Tipo:** seletor com "Sem autenticação" e "Bearer token". Basic, API key e "Herdar" entram no P0-08 com o mesmo layout.
- **Bearer:** campo mono **Token**, com padrão `{{token}}`. Abaixo dele, uma prévia de 12 px:
  - `Resolve para: Bearer demo••••`, com os 4 primeiros caracteres do valor resolvido seguidos de máscara, em `TEXT_MUTED`;
  - `Não resolvido: {{token}} não existe no ambiente ativo`, em `DANGER`;
  - "Informe um token", com o campo vazio.
- **Sem autenticação:** "Esta requisição será enviada sem cabeçalho Authorization."

**Corpo**

- Primeira linha: grupo de radio com quebra, 18 px entre itens e marcador em `ACCENT`. Os itens são **Nenhum**, **form-data**, **x-www-form-urlencoded**, **raw**, **binary** e **GraphQL**.
- Com **raw**, aparece logo depois um seletor de formato: JSON, Texto, XML, HTML e JavaScript.
- À direita da mesma linha, em mono de 11 px `TEXT_MUTED`, aparece `Content-Type: <tipo>` calculado. O valor vale como cabeçalho automático, a menos que o usuário defina Content-Type em Cabeçalhos.

| Tipo | Content-Type automático | Editor |
| --- | --- | --- |
| Nenhum | — | "Esta requisição não envia corpo." |
| form-data | `multipart/form-data` (com boundary no envio) | Tabela de pares com coluna **Tipo** (110 px, Texto ou Arquivo) entre Chave e Valor. Em Arquivo, a célula Valor vira um botão com ícone de clipe que abre o seletor de arquivos do sistema e mostra o nome escolhido, ou "Selecionar arquivo" em `ACCENT_TEXT`. Link "+ Adicionar campo". |
| x-www-form-urlencoded | `application/x-www-form-urlencoded` | Tabela de pares igual à de Params, com link "+ Adicionar campo". |
| raw | JSON `application/json`, Texto `text/plain`, XML `application/xml`, HTML `text/html`, JavaScript `application/javascript` | Textarea mono com no mínimo 150 px de altura e redimensionável na vertical. Para JSON, a validação é feita depois de resolver as variáveis e mostra o erro abaixo, em `DANGER` de 12 px: `JSON inválido: <mensagem>`. |
| binary | `application/octet-stream` | Área clicável de até 560 px, com borda tracejada `BORDER_STRONG`, ícone de arquivo, título "Selecionar arquivo" ou o nome do arquivo, e subtítulo "O conteúdo do arquivo é enviado sem transformação." ou "<tamanho> · enviado como corpo bruto". |
| GraphQL | `application/json` | Duas textareas lado a lado (1.4fr e 1fr): **Query** e **Variáveis GraphQL (JSON)**, esta com validação de JSON. No envio, o corpo é `{"query": ..., "variables": ...}`. |

Cada tipo guarda seu próprio conteúdo, então trocar de tipo não apaga o que foi digitado nos outros. Arquivos são guardados por caminho, e apenas o nome aparece na interface. O envio de multipart e arquivos depende de P1-05: até lá, o transporte pode recusar esses tipos com uma mensagem clara.

### Painel da resposta

- **Cabeçalho (41 px):** o título "Resposta" em 600 vem primeiro. Depois de uma resposta HTTP aparecem as abas **Corpo** e **Cabeçalhos (n)**. À direita ficam, em 12 px:
  - o selo de status, com padding 3/8, raio 4 e peso 600, por exemplo `200 OK` (`SUCCESS` sobre `SUCCESS_BG` para códigos abaixo de 400, `DANGER` sobre `DANGER_BG` a partir de 400);
  - o tempo em ms;
  - o tamanho do corpo em B ou KB, com vírgula decimal.
- **Estados do corpo da área:**
  - Sem envio: "Clique em Enviar para ver a resposta.", centralizado em `TEXT_MUTED`.
  - Enviando: um spinner de 16 px (anel `BORDER_STRONG` com o topo em `ACCENT`) e "Enviando requisição…". O rodapé mostra "Enviando…" com o ponto em `WARNING`.
  - Erro sem resposta HTTP: título em `DANGER` e detalhe em `TEXT_MUTED`, centralizados. Para variável ausente, o título é "Variável não definida" e o detalhe, `{{x}} não existe em "<ambiente>". Defina a variável no ambiente ou troque de ambiente.`. Para URL inválida, o título é "URL inválida" e o detalhe, "Use uma URL completa, começando com http:// ou https://.". Os erros de rede do motor (P0-02) usam o mesmo formato.
  - Cancelado: título "Envio cancelado" e detalhe "O envio foi cancelado antes da resposta.".
- **Aba Corpo:**
  - Uma barra de 8/20 px tem o segmentado **Formatado / Original** (fundo `BG_INPUT`, segmento ativo `BG_SEGMENT_ON`) e o tipo do corpo (por exemplo, `JSON`) em mono de 11 px.
  - Formatado mostra o JSON indentado com números de linha (coluna de 32 px em `TEXT_SUBTLE`, sem seleção) e realce: chaves em `ACCENT_TEXT`, strings em `SUCCESS`, números em `WARNING`, `true`/`false`/`null` em `DANGER` e o resto em `TEXT`. Original mostra o corpo como recebido, em `TEXT_SECONDARY`, com quebra de linha.
  - Corpo vazio (204): "Resposta sem corpo.".
  - Mantenha as ações já existentes de copiar e salvar o corpo como ícones à direita dessa barra.
- **Aba Cabeçalhos:** grade mono de 12,5 px com o nome (220 px, `ACCENT_TEXT`) e o valor (`TEXT_SECONDARY`), linhas de 7 px de padding e divisória `#1F2230`.
- **Aviso 401/403:** fica acima do conteúdo, com margem de 12/20 px, padding de 10/12, raio 8, fundo `DANGER_BANNER_BG` e borda `DANGER_BANNER_BORDER`.
  - O texto é `Enviado com o ambiente "<ambiente>" usando Bearer {{token}} (não resolvido).`, ou com a autorização efetiva mascarada, ou "sem autenticação".
  - Dois botões com contorno: **Abrir ambiente**, que abre o editor do ambiente usado (ou o menu de ambientes, se não havia ambiente), e **Ver autorização**, que vai para a aba Autorização.
  - Os dados do aviso são os do momento do envio, não os atuais.
- A resposta pertence à requisição: trocar de aba mostra a última resposta de cada uma.

### Editor de ambiente (aba `ENV`)

- O padding é 20/24 px, com 16 px entre os blocos.
- **Título:** o nome do ambiente num campo editável de 18/600 e 320 px. Ao lado, o selo **Ambiente ativo** (pílula `SUCCESS_BG`/`SUCCESS`, 12 px) ou o botão com contorno **Usar este ambiente**, que o torna ativo.
- **Ajuda** (até 720 px, `TEXT_MUTED`): "Use `{{variável}}` em qualquer campo da requisição. Variáveis desativadas são ignoradas; valores secretos aparecem mascarados e não vão para o histórico."
- **Tabela:** checkbox (40 px), Variável (1fr, mono), Valor (1.4fr, mono), Secreto (90 px, checkbox) e remover (40 px). Um valor secreto usa campo mascarado. Abaixo, o link **+ Adicionar variável**.
- As alterações valem na hora para o destaque da URL, a espiada e a prévia de autorização, e não marcam requisições como alteradas.

### Rodapé (28 px, `BG_CHROME`)

- À esquerda, o estado: ponto de 6 px e o texto "Pronto" (`SUCCESS`) ou "Enviando…" (`WARNING`).
- À direita, o botão de disposição com ícone. Ele mostra **Lado a lado** quando o layout está empilhado e **Empilhado** quando está lado a lado.
  - **Empilhado:** a requisição fica em cima, com altura pelo conteúdo e no máximo 46% da área, e a resposta ocupa o resto.
  - **Lado a lado:** a requisição ocupa 50% à esquerda, com borda direita, e a resposta fica à direita.
  - Mantenha o divisor arrastável (`v_resizable`/`h_resizable`) e a troca automática para empilhado em janelas estreitas que o protótipo atual já tem.

## Modelo de estado

Proposta para substituir `Workbench`/`Draft` em `main.rs`. Os nomes são indicativos.

```rust
enum Section { Collections, Environments, History }
enum TabKey { Request(RequestId), Environment(EnvId) }
enum RequestTab { Params, Auth, Headers, Body }
enum BodyKind { None, FormData, UrlEncoded, Raw(RawLang), Binary, GraphQl }
enum RawLang { Json, Text, Xml, Html, JavaScript }
enum Auth { None, Bearer { token: String } }          // P0-08 amplia
enum ResponseView { Pretty, Original }
enum ResponseTab { Body, Headers }

struct Pair { enabled: bool, key: String, value: String, description: String }
struct FormField { pair: Pair, kind: FieldKind /* Text | File(PathBuf) */ }

struct Request {
    id: RequestId, name: String, folder: Option<String>,   // None = rascunho
    method: Method, url: String,
    params: Vec<Pair>, headers: Vec<Pair>, auth: Auth,
    body_kind: BodyKind, raw: String, form: Vec<FormField>, urlencoded: Vec<Pair>,
    binary: Option<PathBuf>, graphql_query: String, graphql_variables: String,
    tab: RequestTab, response_tab: ResponseTab, response_view: ResponseView,
    response: ResponseState, dirty: bool,
}

struct Variable { enabled: bool, key: String, value: String, secret: bool }
struct Environment { id: EnvId, name: String, variables: Vec<Variable> }

struct HistoryEntry { request: RequestId, method: Method, name: String,
                      status: Option<u16>, at: OffsetDateTime, environment: String }

struct Workbench {
    section: Section, filter: String,
    requests: Vec<Request>, open_tabs: Vec<TabKey>, active: Option<TabKey>,
    collection_open: bool, folded: HashSet<String>,
    environments: Vec<Environment>, active_environment: Option<EnvId>,
    environment_menu: bool, variables_peek: bool,
    history: VecDeque<HistoryEntry>, side_by_side: bool,
}
```

`ResponseState` mantém as variantes atuais (`Idle`, `Sending(Task)`, `Complete`, `Error`, `Cancelled`). O resultado guarda o nome do ambiente e a autorização mascarada no momento do envio, para o aviso 401/403.

A resolução de variáveis deve usar o núcleo (`myhttp-core`), e não uma cópia na UI. O resultado traz o texto resolvido e a lista de variáveis ausentes, que alimentam o destaque da URL, o aviso abaixo dela, a prévia de autorização e o erro de envio. A precedência entre coleção, pasta e ambiente segue P0-07. Esta tela mostra apenas o ambiente.

## Simulação do protótipo

O protótipo HTML responde com uma API fictícia para demonstrar os estados. No GPUI, mantenha esse comportamento em `demo.rs` enquanto o motor (P0-02) não estiver ligado:

| Requisição | Resultado |
| --- | --- |
| Qualquer rota `/contas…` com token resolvido diferente de `demo-token` | 401 `{"erro": "Token ausente ou inválido"}` |
| `GET /contas/{id}` | 200 com os dados da conta |
| `POST /contas` com raw JSON, form-data ou urlencoded | 201 com o corpo enviado, somado a `id` e `status` |
| `POST /contas` com raw não JSON, binary ou GraphQL | 400 com a mensagem do motivo |
| `GET /usuarios` | 200 com a lista de usuários |
| `PUT` ou `PATCH /usuarios/{id}` | 200 `{"id": 7, "atualizado": true}` |
| `DELETE /usuarios/{id}` | 204 sem corpo |
| Outras rotas | 404 `{"erro": "Rota não encontrada", "caminho": ...}` |

Dados iniciais:

- **Ambientes:**
  - **Local**, com `baseUrl = http://localhost:8080` e `token = demo-token` (secreto), ativo.
  - **Produção**, só com `baseUrl = https://api.exemplo.com`, sem `token`; o envio de "Consultar conta" falha por variável não definida, e o 401 da simulação aparece quando há um `token` resolvido diferente de `demo-token`.
- **Requisições** (coleção "Demo API"):
  - Pasta **Contas:** "Consultar conta" (GET `{{baseUrl}}/contas/42?expand=limites`, Bearer `{{token}}`) e "Criar conta" (POST, raw JSON).
  - Pasta **Usuários:** "Listar usuários", "Atualizar usuário" (PUT) e "Remover usuário" (DELETE).

## Componentes do gpui-kit

| Elemento | Componente sugerido |
| --- | --- |
| Divisor requisição/resposta | `component::resizable` (já em uso) |
| Campos de texto, URL, células | `component::input::Input` / `InputState`; mascarado com `.masked(true)` |
| Textareas de corpo e GraphQL | `component::input::Textarea` |
| Seletor de método, tipo de auth, formato raw, tipo de campo | `component::select` |
| Menu de ambientes | `component::menu` ou `component::popover` |
| Espiada de variáveis | `component::popover` |
| Checkbox das tabelas | `component::checkbox` |
| Tipo de corpo | `component::radio` |
| Formatado / Original | `base::toggle_group` |
| Árvore de coleções | `component::tree` ou a implementação atual com `tree_button` |
| Dica da URL resolvida | `component::tooltip` |
| Spinner | `component::spinner` |
| Rodapé | `component::status_bar` |
| Seletor de arquivo | diálogo nativo de arquivos da plataforma GPUI |

Aplique os tokens pelo tema (`component::theme::Theme`) quando o componente expuser a cor. Quando não expuser, use estilo direto. Não deixe cores literais fora de `theme.rs`.

## Acessibilidade e teclado

- Todo controle é focável. A ordem de tabulação é: busca, trilho, barra lateral, abas, seletor de ambiente, nome, Salvar, método, URL, Enviar, abas da requisição, conteúdo, abas da resposta, rodapé.
- Botões só com ícone têm rótulo acessível: Nova requisição, Fechar aba, Ver variáveis do ambiente, Remover, Copiar corpo.
- Atalhos: `Ctrl+Enter` envia ou cancela um envio em curso, `Enter` na URL envia, `Ctrl+S` salva, `Ctrl+N` cria um rascunho e foca o nome, `Ctrl+W` fecha a aba, `Ctrl+K` busca e `Esc` fecha menus e popovers.
- Contraste medido: `TEXT_MUTED` sobre `BG_APP` dá 6,85:1, `ON_ACCENT` sobre `ACCENT` 7,21:1 e os selos de status passam de 7:1. `TEXT_SUBTLE` dá 3,87:1, então use-o só em contadores, separadores e placeholders, nunca em texto essencial.
- Estados não dependem só da cor. O status tem texto ("401 Unauthorized"), a variável ausente tem mensagem e a alteração não salva muda o texto do botão para "Salvar".
- Verifique o fluxo principal a 100% e 200% de escala (P0-04).

## Ordem de implementação

1. **Tema e tokens:** criar `theme.rs` e trocar as cores atuais.
2. **Estrutura:** barra superior, trilho, barra lateral com três seções, faixa de abas e rodapé. Remover o Inspetor.
3. **Requisição:** cabeçalho com nome e Salvar, barra de URL com destaque de variáveis e as abas Params, Cabeçalhos e Autorização com o novo layout.
4. **Ambientes:** modelo, seletor, espiada, editor em aba e resolução pelo núcleo.
5. **Corpo:** os seis tipos, o Content-Type automático e a validação.
6. **Resposta:** estados, realce, cabeçalhos, aviso 401/403 e histórico.
7. **Ajustes:** atalhos, foco, escala e janela estreita.

## Critérios de aceite

- [ ] Cores, tipografia e medidas seguem esta especificação. Nenhuma cor literal fica fora de `theme.rs`.
- [ ] Abrir, alternar e fechar abas funciona, e o ponto de alteração aparece e some ao salvar.
- [ ] **+** nas abas cria um rascunho, e Salvar o coloca em "Sem pasta".
- [ ] **+** na barra lateral cria uma requisição na coleção ou um ambiente, conforme a seção.
- [ ] A busca filtra a árvore e mostra o estado sem resultado.
- [ ] Params e URL ficam sincronizados nos dois sentidos, com a regra de linhas desativadas.
- [ ] Linhas de Params, Cabeçalhos, form-data, urlencoded e variáveis podem ser adicionadas, editadas, desativadas e removidas.
- [ ] Trocar de ambiente muda o destaque da URL, o aviso de variáveis ausentes, a prévia de autorização e o resultado do envio.
- [ ] "Consultar conta" retorna 200 com **Local**, erro de variável com **Produção** (falta `token`) e erro de variável sem ambiente.
- [ ] Os seis tipos de corpo mostram o editor e o Content-Type corretos e preservam o conteúdo ao trocar de tipo.
- [ ] Enviar vira Cancelar durante o envio, e cancelar mostra o estado de envio cancelado.
- [ ] Os itens do histórico reabrem a requisição e não expõem valores secretos.
- [ ] Lado a lado e Empilhado alternam, e o divisor continua arrastável.
- [ ] O fluxo principal funciona só com o teclado.

## Pendências

- **Tema claro:** ainda não desenhado. Ao criar, mantenha os mesmos nomes de token.
- **Menu de contexto da árvore** (renomear, duplicar, mover, excluir): P0-06.
- **Basic, API key e "Herdar" na autorização:** P0-08, no mesmo layout de duas colunas.
- **Configurações e troca de workspace na barra superior:** fora deste escopo.
