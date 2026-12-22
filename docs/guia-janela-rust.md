# Guia de uso da janela Rust

Este guia cobre a janela em `prototypes/desktop`, não o protótipo em Python nem a linha de comando do motor.

## Compilar e abrir

Em uma sessão gráfica Linux, com Cargo estável e as bibliotecas do workflow (`build-essential`, `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-dev`, `libwayland-dev`, `libfontconfig-dev`, `libfreetype-dev` e `libvulkan-dev`), execute na raiz:

```sh
CARGO_TARGET_DIR=target/desktop-prototype cargo run --locked --manifest-path prototypes/desktop/Cargo.toml
```

Para outro workspace, passe o caminho como primeiro argumento após `--`. Também é possível instalar na sua conta com `python3 tools/install_desktop.py` e abrir **myhttp** pelo menu de aplicativos. Testes do protótipo: `cargo test --locked --manifest-path prototypes/desktop/Cargo.toml`.

## Workspace e rascunhos

Por padrão, o workspace fica em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/desktop.json`. Sem esse arquivo, a janela abre em memória com **Demo API** e os ambientes **Local** e **Produção**, e cria o arquivo no primeiro salvamento. Sem diretório de dados, o salvamento fica bloqueado e a janela mostra um erro.

**Salvar** ou **Ctrl+S** grava a aba atual (requisição, ambiente ou coleção/pasta) e a troca de ambiente ativo, se houver; sem aba aberta, grava só a troca. Mudanças estruturais feitas na árvore são gravadas na hora. O arquivo é JSON v2, gravado por substituição atômica, permissão `0600` e `.lock` ao lado. Um arquivo v1 vira v2 no primeiro salvamento, guardando o original como `<arquivo>.v1.bak`. Se o arquivo mudar no disco depois de aberto, a janela recusa gravar por cima.

Abas de requisição têm rascunho automático: dois segundos após a última edição, o estado vai para `drafts` no mesmo arquivo e volta ao reabrir; salvar a requisição remove o rascunho. Fechar aba de requisição ou de coleção/pasta com alterações pergunta **Salvar**, **Descartar** ou **Cancelar**; a aba de ambiente fecha sem pergunta e mantém o que foi digitado na lista. Coleções e pastas não têm rascunho. Ao fechar a janela, ela tenta gravar os rascunhos e, se sobrar alteração sem rascunho, avisa e só fecha no segundo pedido. Tokens, senhas e valores de ambiente ficam em texto claro no arquivo; marcar uma variável como secreta só a esconde na interface.

## Ambientes e variáveis

O seletor à direita das abas escolhe **Sem ambiente** ou um ambiente; o menu tem **Gerenciar ambientes**. O botão de olho mostra as variáveis ativas, com secretos como `••••••••`, vazios como `(vazio)` e um link **Editar**.

Na seção **Ambientes**, **+** cria **Novo ambiente** com `baseUrl` vazia e abre a aba **ENV**. O editor tem nome, selo **Ambiente ativo** ou botão **Usar este ambiente**, e tabela com Ativar, Variável, Valor, Secreto e remover. Variáveis desativadas são ignoradas; a janela recusa nomes ativos repetidos e variável com valor e sem nome. Edições valem na hora para prévia e envio, mas são gravadas com **Salvar**/Ctrl+S. Trocar o ambiente ativo deixa no rodapé **Ambiente ativo não salvo (Ctrl+S)** até a gravação.

Use `{{nome}}` na URL, parâmetros, cabeçalhos, corpo e autenticação. A precedência é: requisição, ambiente ativo, pastas da mais interna para a externa e coleção. Referências ausentes ficam em vermelho na URL; o envio mostra **Variável não definida**.

## Herança de autenticação

A aba **Autorização** da requisição e a aba **Variáveis e autenticação** de coleções e pastas (menu de contexto da árvore) usam os mesmos campos: **Herdar**, **Sem autenticação**, **Bearer token**, **Basic**, **API key no header** e **API key na URL**. Token, senha e valor ficam mascarados, com **Mostrar** e **Ocultar**.

Vale a primeira regra que não seja **Herdar**, na ordem requisição, pastas da mais interna para a externa e coleção; se tudo herdar, a requisição sai sem autenticação. A aba **Autorização** mostra a regra efetiva e a origem; **Prévia** lista variáveis resolvidas, origens, sobreposições e erros.

Bearer envia `Authorization: Bearer <valor>` e sugere `{{token}}`. Basic envia usuário e senha em Base64 nesse cabeçalho. API key no header usa o cabeçalho com o nome informado; API key na URL substitui o parâmetro de mesmo nome na query string. A regra de autenticação substitui cabeçalho ou parâmetro de mesmo nome escrito na requisição.

## Painel de 401 e 403

Em respostas 401 ou 403, um painel aparece acima do corpo com os dados do envio: a regra efetiva (com origem, ou **Cabeçalho Authorization informado na requisição** se não há regra), o ambiente, as linhas `WWW-Authenticate` e, quando possível, a mensagem do servidor, extraída de campos JSON como `message`, `error_description`, `error`, `error.message` ou `detail`, ou de texto curto, até 240 caracteres.

O painel tem **Abrir ambiente** (abre o ambiente usado; sem ambiente, o menu) e **Ver autorização**. Credenciais reconhecidas viram `••••` no painel e nas mensagens, inclusive codificadas na URL ou em JSON; corpo e cabeçalhos seguem intactos.

Na simulação, a **Demo API** exige `Bearer demo-token` em `/contas…`. **Local** define `token = demo-token`, então **Consultar conta** retorna 200. **Produção** só define `baseUrl`, sem `token`: o envio falha antes do HTTP com **Variável não definida**, sem painel 401. Para ver o 401 simulado, use um `token` resolvido diferente de `demo-token`; no **Modo: HTTP real**, o status vem do servidor.

## Organização da árvore

O trilho à esquerda alterna **Coleções**, **Ambientes** e **Histórico**. A busca no topo filtra requisições pelo nome sem diferenciar maiúsculas, expande ramos com resultados e esconde vazios; sem resultados, mostra **Nenhuma requisição encontrada.**.

Em **Coleções**, **+ Coleção** cria uma coleção e **+** cria uma requisição **Nova requisição** na primeira coleção (ou em **Minha coleção**, se não houver) e abre a aba. Clicar em coleção/pasta recolhe ou expande; em requisição, abre ou ativa a aba. O menu de contexto (botão direito, `Menu` ou `Shift+F10`) tem **Nova requisição**, **Nova pasta**, **Variáveis e autenticação**, **Renomear (F2)**, **Duplicar**, **Mover para cima**, **Mover para baixo**, **Mover para…** (pasta/requisição) e **Excluir (Delete)**, com confirmação. Nome de pasta não pode conter ` / `.

A faixa de abas rola na horizontal. O **+** nela, ou **Ctrl+N**, cria um rascunho de requisição, que só entra no workspace ao ser salvo, na primeira coleção (ou **Minha coleção**). O **Histórico** guarda até 30 envios da sessão, do mais recente para o mais antigo, com método, nome, status, hora e ambiente; clicar reabre a requisição. O histórico fica só em memória.

## Atalhos

- **Ctrl+Enter**: envia ou cancela um envio em curso.
- **Enter** na URL: envia.
- **Ctrl+S**: salva a aba atual; sem aba aberta, salva a troca de ambiente ativo.
- **Ctrl+N**: cria rascunho de requisição e foca o nome.
- **Ctrl+W**: fecha a aba ativa (pergunta ao fechar aba com alterações).
- **Ctrl+K**: foca a busca.
- **Esc**: fecha diálogo, menu ou popover; cancela verbo personalizado.
- **F2** renomeia e **Delete** exclui na árvore; **Menu**/**Shift+F10** abre o menu.
- Em menus e diálogos, setas, **Tab** e **Shift+Tab** percorrem opções; **Enter** ou **Espaço** confirmam. **Tab** e **Shift+Tab** também movem o foco entre campos.

O seletor de método oferece GET, POST, PUT, PATCH, DELETE ou **Personalizado…** para outro verbo válido, como HEAD ou OPTIONS; ele vira maiúsculas e recusa caracteres inválidos.

## Limites conhecidos

- A janela não lê o cofre: `myhttp-secret://` faz o envio falhar com **Credencial não suportada**; envie esse tipo de referência pela linha de comando.
- Só **Nenhum**, raw **JSON** ou **Texto** e **x-www-form-urlencoded** podem ser salvos e enviados; **form-data**, **binary**, **GraphQL** e raw **XML**, **HTML** ou **JavaScript** são recusados ao salvar ou enviar.
- No modo HTTP real, redirecionamentos não são seguidos (3xx aparecem como recebidas). Tempo limite de 30 s (10 s para conectar), resposta completa até 16 MiB e prévia na tela até 512 KiB.
- Requisição **HEAD** com corpo é recusada e pede o corpo **Nenhum**.
- Valores secretos ficam mascarados na tela, mas em texto claro no arquivo; o histórico não persiste entre sessões.
