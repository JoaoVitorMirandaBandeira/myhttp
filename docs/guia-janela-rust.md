# Guia de uso da janela Rust

Este guia cobre a janela em `prototypes/desktop`, não o protótipo em Python nem a linha de comando do motor.

**Enviar manda a requisição de verdade.** A janela abre sem acessar a rede nem o cofre: só o envio ou uma ação da pessoa faz isso. O histórico guarda os envios, e o cofre só é lido quando o envio ou outra ação precisa de uma credencial.

## Começar

- Para instalar e abrir pelo menu, veja [instalação no Linux](instalacao-linux.md). Para rodar do código, instale antes as bibliotecas do workflow (`build-essential`, `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-dev`, `libwayland-dev`, `libfontconfig-dev`, `libfreetype-dev` e `libvulkan-dev`) e, na raiz do projeto, rode `CARGO_TARGET_DIR=target/desktop-prototype cargo run --locked --manifest-path prototypes/desktop/Cargo.toml`.
- O workspace fica em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/desktop.json`. Sem esse arquivo, a janela abre com **Demo API** e os ambientes **Local** e **Produção**, e cria o arquivo no primeiro salvamento.
- Sem diretório de dados, o salvamento fica bloqueado e a janela mostra um erro.
- Em **Coleções**, **+ Coleção** cria uma coleção e **+** cria uma requisição. O menu de contexto (botão direito, `Menu` ou `Shift+F10`) tem **Nova requisição**, **Nova pasta**, **Variáveis e autenticação**, **Renomear (F2)**, **Duplicar**, **Mover para cima**, **Mover para baixo**, **Mover para…** e **Excluir (Delete)**, que pede confirmação. Nome de pasta não pode conter ` / `.
- **Arrastar**: arraste uma requisição pela árvore. Solte na metade de cima ou de baixo de outra requisição para pôr antes ou depois dela; solte numa pasta ou coleção para pôr no fim. Vale entre coleções e grava na hora. Pastas não se arrastam: para movê-las, use **Mover para…**.
- A busca no topo filtra requisições por nome, método, pasta ou URL, sem diferenciar maiúsculas.

## Enviar

- Escolha o método no seletor: GET, POST, PUT, PATCH, DELETE ou **Personalizado…**, para outro verbo válido, como HEAD ou OPTIONS. Ele vira maiúsculas e recusa caracteres inválidos.
- **Ctrl+Enter** ou **Enter** na URL envia. Com um envio em curso, Ctrl+Enter o cancela.
- Em janela estreita (menos de 1180 px), o botão **Enviar** vai para a linha abaixo da URL, alinhado à direita.
- O divisor entre a requisição e a resposta dá espaço ao corpo: lado a lado, ajusta a largura; empilhado, ajusta a altura. No rodapé, **Lado a lado** e **Empilhado** trocam a disposição, e em janela estreita ela fica sempre empilhada. No empilhado, cada aba interna da requisição (**Params**, **Autorização**, **Cabeçalhos**, **Corpo** e **Prévia**) guarda a sua altura, a mesma para todas as requisições. Ela não é gravada: ao reabrir a janela, volta ao padrão.
- Use `{{nome}}` na URL, nos parâmetros, nos cabeçalhos, no corpo e na autenticação. A ordem de valor é: requisição, ambiente ativo, pastas da mais interna para a externa, coleção.
- Uma variável que não existe fica em vermelho na URL, e o envio mostra **Variável não definida**, com o nome do ambiente usado.
- Linhas desativadas em parâmetros, cabeçalhos e formulários (x-www-form-urlencoded) não são enviadas e ficam no arquivo.
- Coleção e pastas têm a tabela **Cabeçalhos**, na configuração de cada uma. Na aba **Cabeçalhos** da requisição, os herdados aparecem antes da tabela, só para leitura, com o nome, o valor, a origem e o estado. Cada um ativo tem o botão **Desativar**, que vale só para esta requisição; desativado, o botão é **Reativar**. Um herdado substituído por um mais próximo não tem botão. Sem herdados, a aba não mostra nada a mais. Na **Prévia**, a seção **Cabeçalhos herdados** mostra os mesmos itens com a origem e o botão **Ir para a origem**.

## Corpo e arquivos

- Tipos de corpo: **Nenhum**, **raw** (**JSON** ou **Texto**), **x-www-form-urlencoded**, **Multipart** (campos de texto e campos **Arquivo**), **Arquivo** (um arquivo inteiro, pelo caminho) e **GraphQL**.
- Multipart e Arquivo são salvos e enviados normalmente.
- **GraphQL** é salvo e enviado como JSON `{"query": ..., "variables": ...}`, com um método que leva corpo, como `POST`. A consulta é texto e pode ter `{{x}}`; em **Variáveis GraphQL** vale a mesma regra de `{{x}}` dentro e fora de aspas do corpo JSON. A janela sinaliza JSON inválido no próprio campo. Variáveis vazias são enviadas como `{}`. Variáveis que não são um objeto JSON, como `[1, 2]`, são recusadas no envio, com o motivo. **GET** e **HEAD** não levam corpo: o envio é recusado com o motivo. Sem `Content-Type` próprio, o envio usa `application/json`. A **Prévia** mostra a consulta e as variáveis com os valores mascarados. Se a resposta vier com status 200 e `errors`, a janela avisa que a consulta falhou; o detalhe está no corpo.
- Não são salvos nem enviados: raw **XML**, **HTML** ou **JavaScript**. A janela recusa a gravação e pede outro formato. (O raw **JavaScript** é um corpo; os scripts da requisição ficam na aba **Scripts**.)
- Requisição HEAD com corpo ou arquivo é recusada. Troque o corpo para **Nenhum**.

## Dados falsos

- `{{faker.<chave>}}` funciona onde `{{nome}}` funciona: URL, parâmetros, cabeçalhos, autenticação, corpo, formulário, upload e valor de outra variável. Nos scripts, a mesma chave é `faker.<chave>()`. Cada ocorrência gera um valor novo, e cada envio também. A prévia mostra **muda a cada envio**; o exemplo da lista de sugestões é fixo e não é enviado.
- Uma variável do usuário com o mesmo nome (`faker.nome`, por exemplo) vence. Chave desconhecida é **Variável não definida**, como qualquer outra.
- Em corpo JSON, sem aspas, texto sai como string com escape, e número e booleano saem crus. Dentro de aspas sai só o texto, com escape.
- Na URL, valor com espaço (como cidade ou empresa) é recusado, como qualquer variável com espaço. Use nos parâmetros ou no corpo.
- CPF e CNPJ têm dígitos verificadores válidos. Cartão usa prefixo de número de teste publicado (Visa, Mastercard ou Amex) e dígito de Luhn. E-mail, URL e domínio usam domínios reservados (`example.com`, `.test`). IPs ficam nas faixas de documentação. Datas e horas são em UTC.

| Chave | Gera | Exemplo | Dentro de JSON sem aspas |
| --- | --- | --- | --- |
| `nome` | nome completo | Maria Silva | texto |
| `primeiro_nome` | primeiro nome | Maria | texto |
| `sobrenome` | sobrenome | Silva | texto |
| `email` | nome.sobrenome@example.com | maria.silva@example.com | texto |
| `usuario` | primeiro nome sem acento e 3 dígitos | maria482 | texto |
| `senha` | 12 caracteres: letras, números e símbolos | Xk7mQp2vLd9R | texto |
| `telefone` | telefone fixo com DDD | (11) 3456-7890 | texto |
| `celular` | celular com DDD | (11) 91234-5678 | texto |
| `cpf` | CPF com dígitos verificadores | 529.982.247-25 | texto |
| `cnpj` | CNPJ da filial 0001, com dígitos verificadores | 11.222.333/0001-81 | texto |
| `rg` | 8 dígitos e um verificador, sem regra oficial | 12.345.678-9 | texto |
| `cep` | CEP | 01310-100 | texto |
| `rua` | nome de rua | Rua das Flores | texto |
| `numero` | número de endereço | 123 | texto |
| `bairro` | bairro de uma lista curta | Centro | texto |
| `cidade` | cidade brasileira de uma lista curta | São Paulo | texto |
| `estado` | nome de estado | São Paulo | texto |
| `uf` | sigla de estado | SP | texto |
| `pais` | país de uma lista curta, em português | Brasil | texto |
| `endereco` | rua, número, bairro e cidade | Rua das Flores, 123 - Centro, São Paulo | texto |
| `empresa` | sobrenome com sufixo (Ltda, S.A. e outros) | Exemplo Ltda | texto |
| `cargo` | cargo de uma lista curta | Analista de sistemas | texto |
| `data` | data a até um ano de hoje, DD/MM/AAAA | 15/03/2026 | texto |
| `data_passada` | data de até 10 anos atrás | 10/01/2025 | texto |
| `data_futura` | data de até 10 anos à frente | 20/06/2027 | texto |
| `data_nascimento` | data entre 18 e 80 anos atrás | 05/08/1990 | texto |
| `hora` | hora do dia, sorteada, HH:MM:SS | 14:30:00 | texto |
| `data_hora` | data e hora a até um ano de hoje | 15/03/2026 14:30:00 | texto |
| `timestamp` | segundos desde 1970, a até um ano de hoje | 1773585000 | número |
| `inteiro` | inteiro de 0 a 9999 | 42 | número |
| `decimal` | decimal de 0.00 a 999.99 | 3.14 | número |
| `preco` | preço de 1.00 a 500.99 | 19.90 | número |
| `booleano` | `true` ou `false` | true | booleano |
| `uuid` | UUID versão 4 | 3f2b8c1e-9a4d-4e6f-8b2a-1c3d5e7f9a0b | texto |
| `palavra` | palavra de uma lista curta, sem acento | casa | texto |
| `frase` | de 4 a 7 palavras, com ponto final | A casa azul fica perto do rio. | texto |
| `paragrafo` | de 3 a 4 frases | A casa azul fica perto do rio. O rio corre devagar entre as pedras. | texto |
| `url` | `https://example.com/<palavra>` | https://example.com/casa | texto |
| `dominio` | `<palavra>.test` | casa.test | texto |
| `ipv4` | IPv4 da faixa 203.0.113.0/24 | 203.0.113.10 | texto |
| `ipv6` | IPv6 da faixa 2001:db8::/32 | 2001:db8:0:0:0:0:0:1 | texto |
| `mac` | MAC com o bit de endereço local | 02:1A:2B:3C:4D:5E | texto |
| `cor_hex` | cor `#RRGGBB` | #3B82F6 | texto |
| `user_agent` | User-Agent de navegador | Mozilla/5.0 (X11; Linux x86_64) … | texto |
| `cartao_credito` | cartão de teste, com Luhn válido | 4111111111111111 | texto |
| `placa` | placa Mercosul | ABC1D23 | texto |
| `latitude` | entre -90 e 90 | -23.550520 | número |
| `longitude` | entre -180 e 180 | -46.633308 | número |

Lista de chaves e geradores: `crates/myhttp-core/src/faker.rs`, a única fonte para o núcleo e para a janela.

## Scripts

Cada requisição tem a aba **Scripts**, com duas fases: **Antes de enviar** e **Depois da resposta**. O texto é JavaScript em modo estrito, com um formato próprio e pequeno. **Não é compatível com `pm.*`** do Postman. A aba mostra a quantidade de fases com texto, como `Scripts (2)`.

- **Antes de enviar** roda antes de as variáveis serem resolvidas. Pode mudar `req`, valendo só para esse envio, e gravar `env`. Se falhar, nada é enviado nem gravado.
- **Depois da resposta** roda depois que a resposta chega. `req` e `res` são somente leitura. Se falhar, a resposta continua na tela, e o que ele gravou em `env` antes do erro vale.
- Com um ambiente escolhido, gravar em `env` vai para ele, e para o arquivo, se o ambiente já foi salvo. Sem ambiente, gravar é erro, com a mensagem **Escolha um ambiente para o script gravar variáveis.**: em **Antes de enviar**, nada é enviado; em **Depois da resposta**, a resposta continua na tela.
- Se a própria requisição define uma variável, ela vence o ambiente, e o valor gravado pelo script não vale neste envio. A janela avisa.

| Nome | O que faz |
| --- | --- |
| `env` | Variáveis em vigor, com o texto cru: `{{x}}` não é resolvido. `env.token` lê (inexistente vira `undefined`), `env.token = v` grava, `delete env.token` remove, `env["nome com espaço"]` e `"token" in env` também funcionam. Número e booleano viram texto; objeto e lista viram JSON. Gravar `undefined`, `null`, `NaN`, função ou texto com `myhttp-secret://` é erro, e o valor anterior fica. |
| `req` | `method`, `url`, `headers` e `body`, como estão na tela, com `{{x}}` cru. `headers` é objeto sem diferença entre maiúsculas e minúsculas e traz só os cabeçalhos da própria requisição: os herdados de coleção e pastas não aparecem nele, nesta versão. `body` é objeto quando o corpo é JSON (inclusive com variável sem aspas, como `{"n": {{x}}}`) e texto nos outros casos. Em Multipart, Arquivo e GraphQL, `body` não existe, e usá-lo dá erro. |
| `res` | Só em **Depois da resposta**. `status`, `headers`, `body` (objeto se for JSON válido, senão texto), `text` (texto cru) e `tempo` (milissegundos). |
| `teste(nome, condição)` | Registra passou ou falhou pelo valor lógico da condição. Não interrompe o script. |
| `faker.<chave>()` | As mesmas chaves de `{{faker.<chave>}}`, com o tipo próprio: número e booleano saem como número e booleano. |
| `console.log(...)` | Registra uma linha; objetos saem como JSON. |

O que o script não muda vai ao envio como estava, byte a byte: cabeçalhos repetidos, inteiros grandes e espaços. Não há acesso a arquivos, processos, rede, módulos, temporizadores nem `await`.

**Exemplos**

Login que grava o token (**Depois da resposta**):

```js
teste("login deu 200", res.status === 200);
if (res.body && res.body.token) env.token = res.body.token;
```

Id e data antes do envio (**Antes de enviar**). `faker.uuid()` é um id novo a cada envio, e `new Date()` é a data e a hora do envio:

```js
req.headers["X-Correlation-Id"] = faker.uuid();
req.headers["X-Enviado-Em"] = new Date().toISOString();
```

Teste de status e de tempo (**Depois da resposta**):

```js
teste("status 2xx", res.status >= 200 && res.status < 300);
teste("responde em menos de 1 s", res.tempo < 1000);
console.log("tempo:", res.tempo, "ms");
```

**Autocompletar.** Ao digitar `env.`, `req.`, `res.` (só em **Depois da resposta**), `faker.` ou o começo de um nome de topo (`env`, `req`, `res`, `teste`, `faker`, `console.log`), a lista aparece. `env.` mostra as variáveis em vigor, com o valor mascarado quando for segredo. ↑ e ↓ escolhem, **Enter** ou **Tab** aceitam, **Esc** fecha. **Ctrl+Espaço** abre a lista quando ela não apareceu sozinha: no editor vazio ou no começo de uma palavra, mostra os nomes de topo; com o nome já completo, mostra o que combina. Não sugere dentro de aspas nem em comentário. Dentro de script, `{{nome}}` é texto comum: escreva `env.nome`.

**Editor.** Números de linha, cores de JavaScript e indentação de 4 espaços. Um editor vazio mostra um exemplo de uma linha.

**Resposta.** Depois de um envio com script, a aba **Scripts** mostra, para cada fase, os testes com ✓ ou ✗, as linhas de `console.log` e os avisos. Um erro aparece com a linha e a fase (`Linha 2: ...`). O rótulo mostra os testes que passaram, como `Scripts (2/3)`, e o texto `erro` quando algum script falhou. Se **Antes de enviar** falha, não há resposta: a mensagem aparece no lugar dela, com o que o script registrou. A aba **Corpo** continua sendo a escolhida depois de cada envio.

**Vindo do Postman**

| Postman | myhttp |
| --- | --- |
| `pm.environment.set("x", v)`, `pm.variables.set` | `env.x = v` (no ambiente escolhido) |
| `pm.environment.get("x")` | `env.x` |
| `pm.request.headers.add(...)` | `req.headers["X"] = "..."` |
| `pm.request.url`, `pm.request.method` | `req.url`, `req.method` |
| `pm.response.code` | `res.status` |
| `pm.response.json()` | `res.body` |
| `pm.response.text()` | `res.text` |
| `pm.response.responseTime` | `res.tempo` |
| `pm.response.headers.get("X")` | `res.headers["X"]` |
| `pm.test("nome", () => ...)` | `teste("nome", condição)`: sem função; a condição é avaliada na hora |
| `pm.expect(x).to.eql(y)` | não existe; escreva `teste("nome", x === y)` |
| `pm.sendRequest`, `pm.cookies`, `pm.iterationData`, `pm.collectionVariables` | não existem |

Ao importar do Postman, coleções, pastas e requisições entram, mas os **scripts de coleção e de pasta** não: a importação avisa que eles não são importados nem executados. Os scripts de requisição (`prerequest` e `test`) entram nas fases **Antes de enviar** e **Depois da resposta**, **comentados** linha a linha com `//`. Reescreva o script no formato acima antes de usá-lo. Nada é executado ao importar.

**Limites**

- Cada script roda no máximo 5 s e usa até 32 MiB de memória. Até 100 testes e 100 linhas de `console.log` são mostrados; uma linha ou um nome de teste acima de 4096 bytes é cortado.
- Sem rede, arquivos, processos, módulos ou temporizadores. Promessa pendente é erro: os scripts são síncronos.
- Em **Multipart**, **Arquivo** e **GraphQL**, não há `req.body`.
- Número acima de 2^53 em `res.body` perde precisão. Use `res.text`, que é o texto cru.
- Uma variável guardada no cofre aparece no script como a referência `myhttp-secret://…`, não como o valor.
- Senha ou token escrito no script fica em texto claro no arquivo, como nos outros campos. A saída de `console.log` e os testes mostram os valores sensíveis conhecidos mascarados.
- A **Prévia** e **Copiar como cURL** não rodam scripts. O cURL sai sem o que eles mudariam, e a janela avisa.
- Não há scripts de pasta nem de coleção, nem formatação de JavaScript.

## Autorização

- Os tipos na aba **Autorização** da requisição, e em **Variáveis e autenticação** de coleções e pastas (menu de contexto da árvore), são **Herdar**, **Sem autenticação**, **Bearer token**, **Basic**, **API key no header** e **API key na URL**. Token, senha e valor ficam mascarados, com **Mostrar** e **Ocultar**.
- Vale a primeira regra que não seja **Herdar**, na ordem requisição, pastas (da mais interna para a externa) e coleção. Se tudo herdar, a requisição sai sem autenticação.
- Bearer envia `Authorization: Bearer <valor>` e sugere `{{token}}`. Basic envia usuário e senha em Base64. API key no header usa o nome informado; API key na URL troca o parâmetro de mesmo nome. A regra substitui o cabeçalho ou parâmetro de mesmo nome escrito na requisição.
- A aba **Autorização** mostra a regra em vigor e a origem. **Prévia** lista variáveis, origens, sobreposições e erros.
- **Cofre.** No envio, uma referência `myhttp-secret://…` é lida do cofre do sistema. Ela pode ser o valor inteiro, vir depois de `Bearer ` ou `Basic `, ou estar numa variável. Dentro de outro texto, o envio é recusado. Se o cofre falhar, o erro é **Credencial indisponível**. A **Prévia** não lê o cofre; ela mostra **•••• (do cofre)**.
- **Guardar no cofre** aparece abaixo do campo secreto (token, senha ou chave) na autorização de requisições, coleções e pastas, e na coluna **Secreto** de variáveis marcadas como secretas em ambientes. Não aparece com campo vazio, com `{{variável}}` ou com referência. Ele grava o valor no cofre e troca o campo pela referência; o valor literal sai do arquivo só ao **Salvar**.
- Se **Guardar no cofre** falhar com o cofre bloqueado ou indisponível, aparece **Usar só nesta sessão**, que guarda o valor em memória. O rótulo **só nesta sessão** fica no lugar do botão, e ao reabrir é preciso informar de novo.
- **OAuth 2…** (botão na aba **Autorização**) abre a tela **OAuth 2**, no lugar das abas. **Voltar (Esc)** fecha.
  - Fluxos: **Authorization Code com PKCE** e **Client Credentials**. No primeiro, **Obter token** prepara a espera e mostra **Abrir navegador** e **Copiar endereço**: o navegador não abre sozinho. O endereço de retorno (porta e caminho) aparece na tela e precisa ser cadastrado no provedor.
  - Ações: **Salvar configuração**, **Obter token**, **Renovar**, **Cancelar** (encerra a espera), **Esquecer tokens** (apaga só do cofre local; o provedor não é avisado), **Remover segredo** e **Usar na requisição atual** (põe `Bearer` com a referência do token na aba).
  - Tokens e o segredo do cliente ficam no cofre, não no arquivo. Obter e renovar usam o cofre e a rede; esquecer tokens e mudar o segredo do cliente usam só o cofre.
  - O envio não renova o token sozinho: use **Renovar**. Trocar fluxo, endpoints ou ID do cliente apaga os tokens. Essa troca é recusada, e a configuração salva não muda, se o cofre falhar. Não há como excluir uma configuração.

## Ambientes e segredos

- O seletor à direita das abas escolhe **Sem ambiente** ou um ambiente. O menu tem **Gerenciar ambientes**. O botão de olho mostra as variáveis ativas: secretas aparecem como `••••••••`, vazias como `(vazio)`, e o link **Editar** abre o ambiente.
- Na seção **Ambientes**, **+** cria um **Novo ambiente** com `baseUrl` vazia. O editor tem nome, **Ambiente ativo** ou **Usar este ambiente**, e a tabela de variáveis (Ativar, Variável, Valor, Secreto e remover).
- Variáveis desativadas são ignoradas. A janela recusa nomes ativos repetidos, nomes inválidos (vazio, com espaço nas pontas, aspas, chaves ou quebra de linha) e variável com valor e sem nome.
- Ambientes não têm rascunho nem gravação automática. Edições valem na hora para prévia e envio, mas só são gravadas com **Salvar** ou Ctrl+S. Trocar o ambiente ativo mostra **Ambiente ativo não salvo (Ctrl+S)** no rodapé até a gravação.
- Fechar a aba de um ambiente com alterações pergunta **Salvar**, **Descartar** ou **Cancelar**. **Descartar** volta ao que está no arquivo. Um ambiente novo, nunca salvo, sai da lista.
- **Fechar a janela** tenta gravar os rascunhos. Se ainda sobrar alteração sem rascunho (requisição, pasta, coleção, ambiente ou troca de ambiente ativo), a janela avisa uma vez, listando o que se perderia, e fecha no segundo pedido. Editar ou salvar algo no meio faz o aviso voltar. A aba **Rede** e a tela **OAuth 2** ficam fora desse aviso (veja **Limites**).
- Rascunho de requisição: 2 s depois da última digitação, a aba guarda um rascunho no mesmo arquivo e volta ao reabrir. Salvar a requisição remove o rascunho. Coleções e pastas não têm rascunho.
- Token, senha ou cabeçalho de autorização digitado e ainda não salvo entra no rascunho como foi digitado, inclusive em linha desativada, e volta ao reabrir. Rascunho gravado por versão anterior, que não guardava esse valor, volta sem ele; ao salvar a aba recuperada sem informá-lo, o valor que já estava no arquivo é mantido. Para apagá-lo, mude o tipo de autenticação ou remova o cabeçalho.
- O que é salvo sem **Guardar no cofre** fica em texto claro no arquivo (tokens, senhas, valores de ambiente e o texto dos scripts), exceto o valor de **Usar só nesta sessão**, que fica só na memória. Marcar uma variável como secreta só esconde na tela.
- O arquivo é JSON v2, gravado de forma atômica, com permissão `0600` e um `.lock` ao lado. Um arquivo v1 vira v2 no primeiro salvamento, e o original fica como `<arquivo>.v1.bak`. A janela recusa gravar se o arquivo mudou no disco depois de aberto.

## Histórico

- O **Histórico** fica no trilho à esquerda. Ele guarda os envios.
- Os registros ficam em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/history/`, um arquivo por workspace, com permissão `0600`. Sobrevivem ao fechar a janela. Sem diretório de dados, a seção avisa e nada é guardado.
- Cada item mostra método, nome, status (ou a falha: DNS, conexão, proxy, TLS, tempo, redirecionamentos, tamanho, protocolo, requisição, envio ou cancelado), URL, hora, duração e ambiente.
- Filtros por **Coleção**, **Método** e **Status** (**2xx**, **3xx**, **4xx**, **5xx** ou **Falha**). Eles se combinam.
- **Guardar até**: 100, 500 (padrão) ou 2000 envios. **Por**: 7, 30 (padrão) ou 90 dias. Reduzir qualquer um pede confirmação, porque apaga o que passar do limite. Os botões esperam a primeira leitura do histórico.
- **Apagar tudo** pede confirmação. O **×** ao lado de um item apaga só ele.
- Clicar em um item abre uma **cópia** da requisição em aba nova, para revisar. Nada é enviado nem salvo. A aba avisa **Cópia do histórico: revise antes de enviar.** e diz se o ambiente ativo é outro. Se a resposta foi guardada, ela aparece nessa aba, com o aviso **Resposta guardada em** e a data do envio. A resposta da aba atual não muda.
- **Guardar respostas** fica junto da retenção e vem desligada. Ligada, guarda o corpo de cada resposta, até 512 KiB por resposta e 50 MiB no total; o aviso ao lado diz que o corpo pode ter dados sensíveis e fica em texto claro neste computador. Desligar não apaga o que já foi guardado: para apagar, use **Apagar tudo** ou o **×** de cada item.
- **Marcar** um item com resposta guardada e marcar outro, depois **Comparar**, mostra as diferenças de status, cabeçalhos e corpo. `−` é a resposta mais antiga e `+` a mais nova. Em JSON, a formatação não conta, mas a ordem das chaves conta e os números são comparados como escritos. Cabeçalhos mascarados nos dois lados não são comparados.
- Numa resposta reaberta do histórico, **Detalhes** mostra o primeiro byte como 0 ms e não traz os cabeçalhos nem o corpo enviados: o histórico não guarda esses dados.
- Credenciais com nome conhecido, como token ou senha, são retiradas antes de gravar. Um valor literal sob nome comum pode ficar gravado, se a janela não o conhecer como segredo.

## Resposta

- Abas da resposta: **Corpo**, **Cabeçalhos** e **Detalhes** (a troca). **Scripts** aparece quando algum script rodou; veja [Scripts](#scripts).
- No **Corpo**, **Formatado**, **Original** e **Árvore** (só para JSON válido de até 512 KiB) mudam a forma de ver. Texto longo vem em blocos, com **Bloco anterior** e **Próximo bloco**. Corpo binário mostra hexadecimal.
- **Quebrar linhas** liga e desliga a quebra de linha. **Buscar** abre a busca no corpo. Enter vai à próxima ocorrência; os botões ↑ e ↓ andam pelas ocorrências, e **×** fecha.
- **Filtrar** abre um campo para mostrar só um trecho de JSON válido de até 512 KiB. Digite um caminho como `$.itens[0].id` ou `itens[0].id` (o `$` é opcional no campo). O trecho vale para **Formatado**, **Original** e **Árvore**: a busca, a seleção, **Quebrar linhas**, os blocos, **Copiar corpo** e a própria Árvore trabalham sobre ele. Em **Formatado** e **Original**, os números do trecho mantêm a escrita do corpo; na **Árvore**, eles aparecem como na resposta inteira, já convertidos. Caminho inválido ou sem valor mostra um aviso e deixa a resposta inteira na tela. Campo vazio ou **×** volta à resposta inteira. Resposta nova começa sem filtro. A sintaxe é só a de caminho simples: `.chave` e `[índice]`, sem a linguagem completa do `jq`. **Salvar corpo…** continua gravando a resposta inteira. Corpo JSON acima de 512 KiB não tem o campo, e um aviso diz por quê.
- Na **Árvore**, cada item cuja chave cabe no formato do filtro tem um botão que copia o caminho do item, a partir da raiz do trecho ou da resposta inteira, como `$.itens[0].id`. O botão também é alcançável pelo teclado. Chave vazia, ou com `.`, `[` ou `]`, não tem o botão, nem os itens dentro dela.
- Quando o texto está cortado, a tela avisa. Em JSON, o Formatado é que é cortado: use **Original** para o texto inteiro. Em texto, a busca cobre só a prévia: use **Salvar corpo…**.
- **Copiar corpo** copia o texto do modo escolhido, com todos os blocos, e com filtro só o trecho; na **Árvore**, copia o Formatado, também do trecho quando há filtro. Fica desligado em corpo binário. **Salvar corpo…** grava a resposta inteira, como foi recebida, com nome sugerido `resposta.json`, `resposta.txt` ou `resposta.bin`. Em stream (`text/event-stream`), os dois usam o texto recebido: o bruto de cada evento guardado, na ordem, mais o bloco final sem linha em branco, se houver. A tela avisa se algum evento antigo saiu da memória ou chegou cortado.
- Com o mouse, selecione um trecho do texto em **Formatado** ou **Original**, dos cabeçalhos recebidos ou de **Detalhes** e copie com Ctrl+C. A cópia de um trecho que atravessa linhas leva as quebras reais do corpo. A **Árvore** e o hexadecimal não têm seleção.
- **Detalhes** mostra status, tamanho, versão HTTP e tempos. Mostra também a URL final. Os cabeçalhos repetidos aparecem sempre. A **Requisição enviada** vem com segredos mascarados e JSON formatado. O que o transporte acrescenta (Host, Content-Length, cookies, proxy) não aparece.

## Executar coleções

- No menu de uma **coleção** ou **pasta** (na árvore, pelo botão direito ou **Menu**), escolha **Executar…**. Ela abre a aba **Executar** da coleção ou pasta. Só uma aba de execução existe por vez: se já houver uma rodando, a janela pede para cancelá-la antes de abrir outra.
- **Requisições**: a lista segue a ordem da árvore, com uma caixa por requisição. **Marcar todas** e **Desmarcar todas** atalham. Só as marcadas são executadas; as demais não são enviadas.
- **Ambiente**: começa com o ambiente ativo, com os valores que aparecem na tela. **Executar sem ambiente** roda sem ambiente. Os valores que os scripts gravam em `env` valem só nesta execução; o ambiente salvo não muda.
- **Dados**: **Escolher…** abre um arquivo CSV (uma iteração por linha, com cabeçalho) ou JSON (uma lista de objetos, um por iteração). A tela mostra quantas iterações serão feitas. Sem arquivo, é uma iteração. **Remover** volta a uma iteração.
- **Se der erro**: **Parar** encerra na primeira falha. **Continuar** segue com as iterações e etapas seguintes.
- As requisições marcadas são executadas como estão **salvas** no arquivo. Se houver alterações não salvas nelas, na coleção ou nas pastas que as alcançam, a tela avisa, mas não bloqueia a execução. O ambiente usa os valores que estão na tela.
- A **Revisão** aponta o que impede o envio. Uma variável indefinida que um script antes da etapa pode definir aparece como aviso neutro, com a frase «precisa ser definida por um script antes». A janela não analisa o script. Sem script antes da etapa, é erro. Um script de depois da resposta da própria etapa não conta para ela.
- A lista e a revisão acompanham a árvore e o ambiente escolhido: duplicar, mover, renomear ou excluir uma requisição atualiza a aba.
- Requisições com corpo **Arquivo** ou **Multipart** não são enviadas pela execução nesta versão: a etapa falha com aviso de preparo, e a tela avisa antes de rodar. O envio normal da janela não muda.
- Os cookies recebidos numa etapa valem nas seguintes, como nos envios da janela, se **Usar cookies** estiver ligado na aba **Rede**.
- **Executar** inicia a execução, e a janela continua respondendo. Se o arquivo de dados ainda estiver sendo lido, **Executar** não começa e a tela pede para aguardar; acione de novo quando a leitura terminar. Depois de iniciada, a execução não aceita mais arquivo de dados.
- Depois de **Executar**, a tela mostra só o andamento ou o resultado: as opções e a lista de requisições só voltam com **Voltar à preparação**, no cabeçalho. **Executar**, também no cabeçalho, repete a execução com as mesmas opções.
- Durante a execução, a tela mostra só o estado de cada iteração e requisição: aguardando, enviando, status HTTP, duração e testes (por exemplo, `2/3`). O texto do erro aparece no fim.
- **Cancelar** interrompe o envio em curso e não envia as etapas que faltavam. Fechar a aba ou a janela também cancela, sem perguntar.
- Ao terminar, o **Resultado** mostra enviadas, falharam, não executadas e o tempo. Escolher uma linha (clique, ou Tab até ela e Enter ou Espaço) abre os detalhes logo abaixo dela: erro, verificações, testes e registros dos scripts de antes e de depois. Erros, segredos e registros aparecem já mascarados. Uma etapa sem verificação nem script diz isso; com script, os registros dele aparecem.
- **Salvar relatório JSON…** e **Salvar relatório JUnit…** gravam o relatório, com os mesmos valores mascarados.
- A tabela mostra até 200 linhas, com aviso quando há mais. No resultado, cada linha é um botão: alcança-se com Tab e escolhe-se com Enter ou Espaço. Durante a execução, as linhas só mostram o estado. O relatório salvo traz todas.
- Execuções feitas pela janela **não entram no Histórico** nesta versão.

## Rede

- Na barra lateral, **Rede** abre a aba **Rede** (item **Proxy e cookies**). Ela vale para os envios deste workspace.
- As preferências ficam em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/rede/`, fora do workspace e das exportações, com permissão `0600`.
- **Proxy HTTP**: **Endereço** (`http://host:porta`; vazio é sem proxy) e **Sem proxy para**. Endereço com usuário e senha é recusado. Variáveis como `HTTP_PROXY` não são lidas.
- **Certificados**: **CA adicional**, **Certificado do cliente** e **Chave do cliente**, em PEM ou DER, com **Escolher…** e **Remover**. A chave não pode ter senha. Só os caminhos são guardados, e os arquivos são relidos a cada envio. Certificado e chave têm de vir juntos.
- **Salvar** (ou Ctrl+S, com a aba Rede aberta) grava proxy e certificados. Se der erro, a tela mostra o motivo e nada muda.
- **Cookies**: **Usar cookies** liga e desliga na hora. Desligado, nada é enviado nem guardado. A lista mostra domínio, caminho, nome, um trecho do valor e validade. O trecho são os 4 primeiros caracteres, se o valor tiver mais de 12; senão, aparece só `••••`. O tamanho vem junto. **×** apaga um cookie, e **Apagar todos** apaga tudo. Cookies de sessão somem ao fechar o myhttp.

## Importar e exportar

- **Importar…** e **Exportar…** ficam abaixo do título da seção **Coleções**.
- **Importar…** pergunta de onde vem: **Arquivo**, que aceita Postman (coleção ou ambiente), Insomnia (exportação JSON v4) e OpenAPI 3.0 ou 3.1, em JSON ou YAML (o YAML do Insomnia é recusado); ou **Pasta do Git**, uma exportação em pasta, como a da [coleção em arquivos](colecoes-em-arquivos.md). Se a pasta escolhida não é uma exportação, a janela usa a subpasta `myhttp-colecoes` dentro dela.
- **Exportar…** pergunta o formato: **Pasta para o Git** ou **Arquivo do Insomnia**.
  - **Pasta para o Git** grava o formato de [coleções em arquivos](colecoes-em-arquivos.md). Se a pasta escolhida já é uma exportação, ela é atualizada; senão, a janela cria a subpasta `myhttp-colecoes` dentro dela. Exportar de novo sem alterações não muda nenhum arquivo.
  - **Arquivo do Insomnia** grava um JSON v4 novo. Um arquivo que já existe é recusado, sem substituição.
  - A exportação lê o **arquivo salvo**. Alterações não salvas não entram, e a confirmação avisa quando há alguma: salve antes para levá-las.
  - Antes de gravar, a confirmação mostra o destino, o aviso do que não é limpo, quantos valores sensíveis são removidos da exportação e onde estavam, sem mostrar o valor. Mostra também as referências ao cofre mantidas: na pasta, o valor continua no cofre deste computador; no Insomnia, o texto da referência fica sem efeito. Nada é gravado antes de **Exportar**.
  - Pasta que já é uma exportação é atualizada: os arquivos listados são sobrescritos pelo workspace salvo. A janela não mescla mudanças do Git; faça commit antes de exportar.
  - Depois de gravar, o rodapé mostra o destino. Uma falha aparece no topo, com o caminho que causou o erro.
- Scripts importados entram na aba **Scripts** comentados, linha a linha com `//`, e a janela pede a reescrita. Veja [Scripts](#scripts).
- Antes de gravar, a janela mostra o que entra e pede **Importar** ou **Cancelar**.
- O que entra vira cópia, numa única gravação. Nada existente é substituído, e o ambiente ativo não muda.
- Duplicatas: requisições que parecem já existir (mesmo método, URL, pasta e nome) e ambientes com o mesmo nome aparecem desmarcados. Marque cada uma, ou use **Marcar todas** e **Desmarcar todas**. Só as marcadas entram, como cópias.
- Para levar uma única requisição para fora, use **Copiar como cURL**.
- **Copiar como cURL** não roda os scripts da requisição: o comando sai sem o que eles mudariam, e a janela avisa. Veja [Scripts](#scripts).
- **Copiar como cURL**, no cabeçalho da requisição, copia a requisição como está na tela, mesmo sem salvar, para a área de transferência, com o mesmo preparo do envio: variáveis e referências `myhttp-secret://` resolvidas, autenticação herdada e credenciais reais (`Authorization`, cookie, API key e demais segredos). **O comando copiado contém as credenciais em texto claro**; confira antes de compartilhar. Se faltar variável ou o cofre não responder, nada é copiado e a janela avisa o motivo. Cookies guardados de respostas anteriores não entram no comando. Em **Multipart**, o comando inclui os campos na ordem da tela e usa os caminhos dos arquivos; caminho relativo sai relativo, e a janela avisa que o terminal o resolve pela pasta dele, não pela do app. A janela avisa quando o corpo fica de fora por ser **Multipart** sem campos ou **Arquivo**. O corpo **GraphQL** sai como é enviado, em JSON.
- **Colar cURL**: cole um comando que começa por `curl`, ou por um caminho que termina em `/curl`, como `/usr/bin/curl`, no campo de URL (Ctrl+V). Comentários `#` antes do comando são pulados. Se a aba estiver vazia, ela é preenchida; se não, abre outra aba. As opções `-F` (`--form`) e `--form-string` viram campos **Multipart**; `-F` com `@caminho` vira campo de arquivo. Um campo que o Multipart não representa (sem `=`, com `-` como entrada padrão ou com vários arquivos) é ignorado com aviso, e o aviso também cobre caminho relativo e quebra de linha perdida num valor. Opções desconhecidas são listadas como avisos. Nada é executado nem lido do disco.

## Atalhos

- **Ctrl+Enter**: envia, ou cancela o envio em curso. Não vale com a busca focada.
- **Enter** na URL: envia.
- **Ctrl+S**: salva a aba atual (requisição, ambiente, coleção, pasta ou Rede). Com requisição, ambiente ou Rede aberto, também grava a troca de ambiente ativo; sem aba aberta, grava só essa troca.
- **Ctrl+N**: cria rascunho de requisição e foca o nome.
- **Ctrl+W**: fecha a aba ativa. Pergunta se há alterações, exceto na aba **Rede**, que fecha sem perguntar.
- **Ctrl+Tab** e **Ctrl+Shift+Tab**: próxima e anterior aba.
- **Ctrl+K**: foca a busca. Com ela focada, ↑ e ↓ selecionam o resultado anterior ou seguinte na árvore, e **Enter** abre o selecionado.
- **Ctrl+Espaço** num campo de texto (URL, parâmetros, cabeçalhos, autenticação, corpo e scripts): abre as sugestões do ponto do cursor, mesmo sem texto novo. Não digita espaço nem altera a requisição.
- **Esc**: fecha diálogo, menu ou popover; cancela verbo personalizado; volta da tela OAuth 2.
- **F2** renomeia e **Delete** exclui na árvore; **Menu** ou **Shift+F10** abre o menu.
- Com a tela OAuth 2 aberta, os atalhos das abas não valem. Use **Salvar configuração**.
- Em menus e diálogos, setas, **Tab** e **Shift+Tab** percorrem opções; **Enter** ou **Espaço** confirmam.

## Limites conhecidos

- A janela não acessa a rede nem o cofre ao abrir: só o envio ou uma ação da pessoa faz isso.
- Redirecionamentos não são seguidos: um 3xx aparece como recebido. Tempo limite total de 30 s e de 10 s para conectar; em **Multipart** e **Arquivo**, o total não vale e só o de conexão (10 s) conta. Resposta completa até 16 MiB; prévia na tela até 512 KiB.
- Resposta `text/event-stream` com status 2xx: o total de 30 s vale só até os cabeçalhos, e os eventos aparecem na lista à medida que chegam, com hora, tipo, id e dados. Cada evento aberto mostra os dados formatados se forem JSON. **Cancelar** encerra a conexão e mantém o que chegou. A lista guarda até 1.000 eventos ou 1 MiB e desenha os últimos 200; o que sai da memória aparece como aviso. Ao subir a lista, ela para de acompanhar e mostra **Ir para o fim**. Detalhes em `docs/transporte-http.md`.
- Proxy com usuário e senha e chave protegida por senha não são suportados.
- Fechar a janela avisa só sobre requisições, pastas, coleções, ambientes e troca de ambiente ativo. A aba **Rede** e a tela **OAuth 2** não avisam: o que não foi salvo nelas se perde. Na tela **OAuth 2**, trocar de configuração também perde o que foi digitado.
- Depois do primeiro aviso, o segundo pedido fecha sem perguntar de novo, se nada for editado ou salvo no meio.
- Fora da tela OAuth 2, segredos novos no cofre só são criados por **Guardar no cofre**.
- Respostas mostram credenciais como vieram, sem mascarar.
- Corpos raw XML, HTML e JavaScript não são salvos nem enviados.
- A exportação passa pela mesma limpeza do motor (`export-files`), que também tira linhas vazias do texto dos cabeçalhos. Corpos, variáveis de nome comum e scripts não são limpos: revise antes de compartilhar.
- A janela não mescla. Exportar para uma pasta que já é exportação sobrescreve os arquivos listados; para trazer mudanças do Git, importe a pasta como cópia ou, no terminal, use `import-files` antes de exportar.
- A importação de uma pasta não traz os perfis OAuth nem as demais configurações do arquivo; a prévia avisa quais. Os itens entram como cópias, com IDs novos.
- A janela não exporta para o Postman e não tem comandos do Git.
- Scripts são de requisição só: não há scripts de pasta nem de coleção. Limites e diferenças do Postman estão em [Scripts](#scripts).
- Mover o workspace deixa as preferências de rede para trás. Com duas janelas no mesmo workspace, a última gravação dessas preferências vence.
- Fechar a janela durante um pedido OAuth pode deixar um token no cofre cujos dados não foram gravados no arquivo.
- Se o cofre não gravar o token ou o segredo do cliente, ele fica só na memória até fechar o myhttp.
- Se o arquivo de preferências de rede não puder ser lido (por exemplo, JSON quebrado), a aba **Rede** avisa ao abrir, e o envio e a gravação ficam bloqueados. Um arquivo válido com configuração que não envia (por exemplo, proxy inválido editado à mão) também é avisado ao abrir; o envio não sai, mas a gravação continua liberada.
