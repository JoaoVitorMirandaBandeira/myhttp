# Separação de credenciais e cofre no Linux

A crate `myhttp-secrets` oferece referências a credenciais, migração seletiva e exportação sanitizada. O motor Rust usa essas referências nos comandos `check` e `send`.

A janela Rust resolve as mesmas referências no envio em "HTTP real", com as regras do `send`. A prévia e o modo de simulação não leem o cofre. A janela cria referências `keyring/` pelo botão "Guardar no cofre", na autenticação (token, senha ou chave) e nas variáveis marcadas como secretas: o valor vai ao cofre do sistema e o campo passa a mostrar a referência `keyring/`, só depois de a gravação dar certo. Quando essa gravação falha porque o cofre está bloqueado ou indisponível, o botão "Usar só nesta sessão" guarda o valor só em memória e o campo passa a mostrar a referência `session/`; ela some ao fechar o aplicativo, e o envio então pede a credencial de novo. Apagar itens do cofre ainda não existe nela, e um valor trocado fica no cofre sem uso. A resposta do servidor aparece como foi recebida, mesmo que devolva a credencial; só o painel de 401 e 403 a mascara, quando tem 4 caracteres ou mais.

## Formato das referências

Em vez de gravar tokens, senhas ou chaves em texto claro, o workspace persiste referências no formato:

- `myhttp-secret://keyring/<id>` — segredo armazenado no cofre do sistema Linux via Freedesktop Secret Service / XDG Portal (`oo7`, implementação pura em Rust sem dependência de `libsecret`).
- `myhttp-secret://env/<VAR>` — segredo lido de uma variável de ambiente do processo (ideal para execução local controlada e pipelines de CI sem cofre gráfico).
- `myhttp-secret://session/<id>` — credencial temporária mantida apenas em memória durante a sessão atual.

O motor resolve referências em valores completos e em variáveis usadas pela requisição. Por exemplo, uma variável de ambiente do workspace pode ter o valor `myhttp-secret://env/CI_TOKEN` e ser usada como `{{token}}` no campo de autenticação. Se a referência for inválida ou o segredo estiver indisponível, o envio é interrompido antes da conexão.

## Sessões sem cofre disponível

Quando o daemon Secret Service está bloqueado ou ausente (por exemplo, sessões headless, containers ou ambientes sem keyring ativo):

1. `SecretResolver::vault_status()` retorna `VaultStatus::Locked` ou `VaultStatus::Unavailable` com `action_hint` explicando o que fazer.
2. O usuário pode informar credenciais temporárias com `set_session_secret()` ou `store_or_session()` (que usa `StoredIn::Session`), ou apontar para `myhttp-secret://env/<VAR>`.
3. As credenciais temporárias nunca são gravadas em disco.

## Migração revisável de valores antigos

O fluxo em duas etapas evita sobrescrever credenciais sem revisão prévia:

1. **`plan_workspace_migration`** (`myhttp-engine --workspace <arquivo> secrets plan`):
   - Lê o JSON (v1 ou v2) sem modificá-lo;
   - Identifica valores de `auth_value` em texto claro, inclusive os guardados em regras inativas, e variáveis com nomes sensíveis (`token`, `secret`, `password`, `senha`, `api_key`, `api-key` etc.) em coleções, pastas, ambientes, requisições e rascunhos.
   - Identifica, em `headers` de requisições e rascunhos, os cabeçalhos sensíveis da lista abaixo e os nomeados por regras "API key no header", inclusive em linhas desativadas com `#`. O valor inteiro vai para o cofre (em `Authorization: Bearer xyz`, `Bearer xyz`) e a referência ocupa o lugar dele no próprio cabeçalho.
   - Não propõe valores que tenham qualquer `{{variável}}`, como `{{prefixo}}-{{token}}`: o envio precisa continuar expandindo o texto, e quem deve ser migrado são as variáveis que o formam. Só são propostas as que têm nome sensível, e a parte literal de um valor como `abc{{x}}` continua no arquivo.
   - Exibe uma prévia mascarada (sem nenhum trecho do valor nos cabeçalhos) e uma referência ilustrativa;
   - Detecta arquivos de backup adjacentes (`.v1.bak`, `.bak` e `.N.bak`) e emite `BackupGuidance` explicando que backups antigos preservam valores em texto claro e orientando validação e limpeza segura após a migração.
2. **`apply_workspace_migration`** (`myhttp-engine --workspace <arquivo> secrets apply`):
   - Adquire o lock exclusivo `workspace.json.lock` (`0600`);
   - Gera um identificador novo para cada credencial aprovada e grava o valor no `SecretStore` **antes** de reescrever o arquivo; se o cofre falhar, o workspace permanece inalterado;
   - Guarda o arquivo anterior em um backup novo (`0600`): `workspace.json.bak`, depois `workspace.json.2.bak`, `.3.bak` etc., sem sobrescrever os existentes;
   - Substitui apenas os itens selecionados pelas respectivas referências e publica o novo arquivo atomicamente. Se a troca falhar, remove o backup novo e tenta apagar do cofre os itens recém-gravados.

### Como aplicar

```sh
myhttp-engine --workspace workspace.json secrets plan
myhttp-engine --workspace workspace.json secrets apply req:login:auth env:dev:token
myhttp-engine --workspace workspace.json secrets apply --all
```

Feche o aplicativo antes, para que um salvamento dele não regrave os valores antigos. Os IDs são os do plano; use aspas nos que têm espaços. Sem IDs nem `--all`, o comando só mostra o plano. Um ID fora do plano (inclusive um já migrado) interrompe tudo antes de gravar. Com o cofre bloqueado ou indisponível, o comando termina com erro e não altera o workspace.

A janela Rust resolve as referências no envio em HTTP real, com as regras do `send`; a prévia e o modo de simulação não leem o cofre.

### Backups antigos

O backup criado pelo comando e os anteriores (`.v1.bak`, `.bak`, `.N.bak`) **ainda têm os valores em claro**:

1. Valide as requisições principais com `check` e `send`.
2. Depois, apague os backups e as cópias deles em outros lugares (sincronização, backup do sistema). Apagar o arquivo não garante a remoção física do disco.
3. Se algum foi compartilhado ou saiu da máquina, troque (rotacione) os tokens.

Para reverter antes disso, feche o aplicativo e copie o backup desejado sobre o workspace.

## Proteção contra vazamento

- `SecretValue` usa `zeroize::Zeroizing<String>` e imprime apenas `SecretValue([REDACTED])` em `Debug`.
- `Redactor` remove ocorrências de segredos resolvidos em textos e mascara cabeçalhos sensíveis (`Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie`, `X-Api-Key`, `Api-Key`, `X-Auth-Token`) preservando apenas o esquema (`Bearer [REDACTED]`).
- `sanitize_workspace_for_export` (`myhttp-engine --workspace <arquivo> secrets sanitize-export`) remove valores de autenticação, variáveis e cabeçalhos reconhecidos como sensíveis, inclusive em rascunhos. Um `auth_value` formado só por `{{variáveis}}`, com ou sem o esquema `Bearer`/`Basic`, é preservado para manter o vínculo; valores literais ou mistos saem vazios e a variável citada continua sujeita às regras de limpeza. Nos cabeçalhos, além da lista acima e das regras "API key no header", vale o critério dos nomes de variáveis, com `-` lido como `_` (`X-Api-Token`, `X-Access-Key`); a migração e o `Redactor` não usam esse critério. Em `params`, no corpo de formulário e na URL, esvazia os parâmetros sensíveis e os nomeados por regras "API key na URL" da requisição, das pastas ancestrais ou da coleção (em rascunhos, de qualquer pasta da coleção; com a requisição movida para outra coleção, valem as regras da coleção original e as da atual). Também esvazia os parâmetros de URLs pré-assinadas — `X-Amz-Signature`, `X-Amz-Security-Token`, `X-Amz-Credential`, `X-Goog-Signature`, `X-Goog-Credential`, `sig` e `Signature` —, sem diferenciar maiúsculas e comparando o nome inteiro (`sig` não atinge `design`); a regra vale só para parâmetros, não para nomes de variáveis nem de cabeçalhos. O mesmo alcance vale para "API key no header", aqui e na migração. Quando o valor inteiro de uma variável é uma URL com esquema (inclusive `{{variável}}://`), os mesmos parâmetros sensíveis são esvaziados nela (com as regras da coleção ou, em ambientes, com os nomes sensíveis padrão). Também remove `usuario:senha@` de URLs em `url` e em variáveis, salvo quando a senha é formada só por `{{variáveis}}`. O `name` de uma requisição que seja uma URL com esquema (o aplicativo copia a URL quando ela é salva sem nome) recebe a mesma limpeza da `url`. Em `desktop_disabled_variables`, esvazia o `value` quando `secret` é `true`, o nome é sensível ou está listado em `desktop_secret_variables`, aplicando às URLs a mesma limpeza das variáveis ativas; em `desktop_secret_variables`, esvazia o valor das variáveis ativas com aqueles nomes. Nos campos de texto de `upload` multipart, aplica a mesma regra dos campos de formulário, mantendo os nomes e os campos de arquivo. A exportação preserva referências válidas.

## Limites

- O corpo da requisição não é migrado. Na exportação, só os campos de formulário e os campos de texto de `upload` multipart com nome sensível são esvaziados; o corpo JSON e o de texto não são verificados, porque não há como distinguir credencial de dado. Uma variável de nome comum usada como senha também sai como está. Os dois comandos de exportação avisam disso no stderr.
- Os importadores removem as referências que vierem no arquivo. Um workspace copiado de terceiros e aberto diretamente as mantém: revise a origem antes de enviar.
- A migração só lê `headers` em texto, o formato que o envio usa, e não propõe credenciais escritas em `params` ou na URL.
- Nomes de API key escritos como `{{variável}}` em `auth_name` não são expandidos ao procurar cabeçalhos e parâmetros.
- Uma senha com `/`, `?` ou `#` sem codificação torna a URL inválida e não é reconhecida pela exportação.
