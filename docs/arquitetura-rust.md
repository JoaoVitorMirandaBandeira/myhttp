# Arquitetura Rust

O executável `myhttp-engine` valida workspaces v1 e v2 e prepara requisições salvas sem abrir a janela, enviar tráfego ou imprimir credenciais. A preparação inclui escopo de variáveis, autenticação, URL, cabeçalhos e payload. O comando `migrate` cria um backup v1 antes de publicar o arquivo v2 por substituição atômica. Nesta etapa, os formatos compartilham o mesmo modelo de dados.

A interface Rust em `prototypes/desktop` usa GPUI via `gpui-kit`. A decisão é manter GPUI para evoluir a interface e integrar o motor HTTP. A alternativa é comparar um protótipo equivalente em `gtk-rs` se o pacote falhar num ambiente Ubuntu suportado, se houver uma regressão de acessibilidade sem correção viável ou se a comparação de desempenho da #11 indicar que o custo de inicialização e memória compromete a versão distribuída.

O núcleo trata dados serializáveis, regras de preparação e migração. O transporte lida com rede, cancelamento, limites e respostas. A UI cuida de rascunhos, navegação, estado de execução e renderização. A CLI e a UI devem chamar o mesmo núcleo e transporte quando o motor assumir o envio. A migração usa o arquivo de bloqueio `workspace.json.lock`. Operações futuras de gravação em Rust devem adquirir o mesmo bloqueio antes de modificar o workspace.

O novo transporte precisa ser comparado com o curl em HTTP/1.1 e HTTP/2, proxies, certificados do sistema, autenticação, streaming limitado e paridade dos cabeçalhos. A seleção da biblioteca de rede faz parte desse experimento.

A troca do fluxo padrão exige testes de importação e equivalência, execução em servidores controlados, um fluxo de migração ensaiado e pacote de desktop validado.

## Validação do protótipo GPUI no Linux

A verificação usou Ubuntu 26.04.1, GNOME em Wayland, Intel Core i5-13420H, x86-64, kernel 7.0.0-48 e Rust 1.100.1. O binário em perfil `dev`, com `debug = 0`, ocupou 167,6 MiB. Uma cópia do mesmo ELF após `strip --strip-unneeded` ocupou 98,3 MiB. Esses valores são da compilação local.

O caminho Wayland nativo foi confirmado pelo protocolo `xdg_toplevel` e pela confirmação de configuração da superfície. A árvore AT-SPI expôs os controles do editor e os estados da resposta. Foi possível acionar Enviar, cancelar, enviar novamente e abrir os cabeçalhos por AT-SPI. A fala do Orca e uma sessão dedicada do Xorg ficam para a validação de distribuição.

O teste abriu o aplicativo três vezes por configuração, sem limpar o cache do sistema. O tempo foi medido do início do processo até o controle Enviar aparecer na árvore AT-SPI. O RSS foi amostrado nesse ponto em `/proc/<pid>/status`.

| Sessão | Mediana de abertura | Mediana de RSS |
| --- | ---: | ---: |
| Wayland nativo | 1,83 s | 232,5 MiB |
| XWayland a 100% | 2,64 s | 238,0 MiB |
| XWayland a 200% | 1,62 s | 231,8 MiB |

Para repetir em X11 com 200%, execute o binário com `env -u WAYLAND_DISPLAY GPUI_X11_SCALE_FACTOR=2`. Use `1` para 100%. Nas duas escalas foi possível enviar pelo teclado, receber um 200, abrir um rascunho, digitar no nome, salvar e fechar a aba. A alternância entre lado a lado e empilhado foi exercitada a 100%. A 200%, a janela de teste atingiu o limite de largura lógica para a disposição empilhada.

O tema validado é o escuro do myhttp. Em janela larga, o rodapé alterna a disposição dos painéis. Abaixo de 1180 px lógicos, os painéis ficam empilhados e o trilho abre a navegação lateral. Em ambos os casos, o envio sai pela rede.

O ELF local tem como `NEEDED` no `readelf -d` `libxcb.so.1`, `libxkbcommon.so.0`, `libxkbcommon-x11.so.0`, `libgcc_s.so.1`, `libm.so.6` e `libc.so.6`. O `ldd` acrescenta as dependências transitivas `libXau.so.6`, `libXdmcp.so.6` e `libxcb-xkb.so.1`. Wayland (`libwayland-client.so`), Vulkan (`libvulkan.so.1`) e EGL (`libEGL.so.1`) aparecem no binário como carregamento dinâmico, não como `NEEDED`. O job `desktop` do CI instala em Ubuntu 24.04 `build-essential`, `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-dev`, `libwayland-dev`, `libfontconfig-dev`, `libfreetype-dev` e `libvulkan-dev` para compilar e testar o protótipo. A máquina de referência tem o carregador Vulkan e drivers Mesa. A instalação em máquina limpa, o pacote de distribuição e as medições de distribuição pertencem à #12.

### Riscos da escolha do GPUI

- A interface depende da feature `gpui-pre` do `gpui-kit 0.12` (`prototypes/desktop/Cargo.toml` e `Cargo.lock`).
- Vulkan (`libvulkan.so.1`) e EGL (`libEGL.so.1`) são carregados dinamicamente, não como `NEEDED`; a máquina de referência tem carregador Vulkan e drivers Mesa.
- O RSS mediano na abertura ficou entre 231,8 e 238,0 MiB (232,5 MiB no Wayland nativo); a interface ainda não foi medida por tamanho de coleção.
- O binário foi medido apenas no perfil `dev` com `debug = 0` (167,6 MiB; 98,3 MiB após `strip`), não em release.
- A fala do Orca e uma sessão dedicada do Xorg ainda não foram validadas.

## Arquivo da janela Rust

A janela lê e grava `$XDG_DATA_HOME/myhttp/desktop.json` (ou `~/.local/share/myhttp/desktop.json`), no formato v2; um caminho passado como primeiro argumento substitui o padrão. O arquivo é separado do `workspace.json` porque este pertence ao aplicativo Python, que não lê a versão 2: apontar a janela para ele o converte no primeiro salvamento, deixando o backup `.v1.bak`. Sem arquivo, a janela mostra os exemplos e só grava no primeiro salvamento; um arquivo ilegível, ou alterado por fora depois de aberto, não é sobrescrito. Descrições de linhas e variáveis desativadas ou secretas ficam em chaves `desktop_*` dos campos extras (os segredos continuam em texto puro).

## Pastas e rascunhos no formato v2

No núcleo, `Collection` passou a carregar `folders: Vec<Folder>` para dar identidade e ordem às pastas declaradas; `Request.folder` continua sendo o caminho textual separado por `" / "`, e pastas referenciadas só por requisições continuam válidas na árvore. O módulo `organize` concentra as operações de coleção, pasta, requisição e rascunho, preservando IDs em renomear/mover, gerando IDs novos em duplicações e rejeitando com erro tipado (sem alteração parcial) casos como ID inexistente ou ambíguo, nome vazio, nome de pasta com `" / "`, colisão de caminho e mover pasta para dentro de si mesma. Rascunhos reconhecidos ficam em `workspace.extra["drafts"]` como lista `{ id, collection_id?, request }`; entradas desconhecidas ou em outro formato são preservadas, e operações de exclusão/aplicação só removem os rascunhos reconhecidos correspondentes.

Para cada variável vence a última definição nesta ordem crescente de prioridade — coleção, pastas declaradas da raiz até a mais próxima, ambiente ativo e requisição. A busca segue o caminho completo, mesmo com trechos implícitos ou IDs repetidos. `Workspace::inspect` informa o ambiente, as origens das variáveis usadas (inclusive indiretamente, da vencedora às sobrepostas) e a regra de autenticação com sua origem.

Coleção e pasta usam os mesmos campos `auth_type`, `auth_name` e `auth_value` da requisição. Nelas, a ausência de `auth_type` equivale a `Herdar`. A busca começa na requisição e sobe pelas pastas até a coleção. `Nenhuma` interrompe a busca. Sem regra, não se acrescenta credencial. O aplicativo Python rejeita `Herdar`.

Coleção e pasta podem ter `headers`, com linhas `Nome: valor` como as da requisição. O preparo junta, nesta ordem, os cabeçalhos da coleção, os das pastas da mais externa para a mais interna e os da requisição. Os nomes comparam-se sem distinguir maiúsculas de minúsculas, e o nível mais próximo vence: um herdado com o mesmo nome de um mais próximo fica substituído e não é enviado. Uma linha `# ` nessas listas fica desativada, como na requisição. Para desativar só nesta requisição um cabeçalho herdado, ela guarda o nome em `disabled_inherited_headers`; o `# Nome: valor` da própria requisição não desativa herdados. Ambos os lugares são lidos pelo núcleo, que devolve cada herdado com a origem e o estado (ativo, substituído ou desativado) para a janela e para o envio; o cURL copiado usa o mesmo preparo. Uma requisição sem herdados não muda.

A autenticação substitui todos os cabeçalhos de mesmo nome, herdados ou não, sem distinguir maiúsculas de minúsculas. A API key na URL substitui todas as ocorrências em `params` e na URL e aparece uma única vez. O nome do parâmetro é comparado após decodificar a URL, distinguindo maiúsculas de minúsculas.

## Linhas desativadas

Em cabeçalhos, parâmetros e formulários, uma linha que começa com `# ` (cerquilha e espaço) está desativada: o preparo não a envia nem resolve as variáveis dela, a inspeção não as acusa e a cópia como cURL a ignora. O corpo JSON e o de texto não mudam. O núcleo lê e escreve essas linhas com `read_pair_lines` e `write_pair_line`. A escrita recusa um item ativo cujo nome começa com `# `, que seria lido como desativado.

Os importadores do Postman e do Insomnia gravam os itens desativados como linhas desativadas, e os valores deles ficam no workspace. Na exportação sanitizada e na do Insomnia valem as mesmas regras das linhas ativas: nomes sensíveis em cabeçalhos, parâmetros e campos de formulário são limpos, e o corpo JSON e o de texto não são verificados. Variáveis, corpo e autenticação desativados continuam omitidos. Na consulta do Postman com `%` ou `+`, só os parâmetros ativos vão para a URL; um valor desativado com esses caracteres é codificado de novo se for reativado.

O aplicativo Python não conhece a marcação. Um cabeçalho `# Nome: valor` faz o envio falhar por nome inválido, e um parâmetro ou campo de formulário `# nome=valor` é **enviado**, com o nome `# nome`. Uma linha desativada sem o separador também faz o envio falhar.

## Limite da separação de credenciais

A migração para o cofre não altera o corpo da requisição. A exportação sanitizada esvazia só os campos de formulário com nome sensível; no corpo JSON e no de texto não há como distinguir credencial de dado. Uma credencial escrita no corpo continua no workspace e, fora desses campos, no arquivo exportado. Os demais limites estão em [Separação de credenciais](cofre-credenciais.md#limites).

## Upload de arquivo e multipart no formato v2

Sem alterar a versão do arquivo (`version` continua 1 ou 2), `Request` aceita o campo opcional `upload`, omitido quando não há arquivo nem formulário. Com ele, `body_type` permanece `"Nenhum"` para preservar a compatibilidade estrutural com leitores legados. O aplicativo Python recusa workspaces com `upload`: ele aceita apenas a versão 1 e rejeita campos extras em `Request(**r)`.

- `upload` tem duas variantes identificadas por `"type"`: `"file"` (`path`) e `"multipart"` (`fields`, lista ordenada de campos). Cada campo multipart tem `"type"` igual a `"text"` (`name`, `value`) ou `"file"` (`name`, `path`, além de `file_name` e `content_type` opcionais). Campos repetidos são permitidos e preservam a ordem.
- As variáveis `{{nome}}` são resolvidas em `path`, `name`, `value`, `file_name` e `content_type` com as mesmas regras e limites de expansão do corpo comum; o núcleo (`myhttp-core`) apenas entrega os dados resolvidos em `PreparedUpload` via `Workspace::prepare_upload` / `prepare_upload_with_secrets`, sem ler arquivos do disco.
- Os caminhos são usados como escritos: caminhos relativos partem da pasta em que o motor foi chamado e `~` não é expandido.
- A persistência e a exportação gravam somente os caminhos, nunca o conteúdo dos arquivos; a limpeza de credenciais (`sanitize_workspace_for_export`) trata os campos de texto do upload como já trata o corpo de formulário comum (sem removê-los). A exportação para Insomnia registra `ExportLoss::Upload` e a cópia como cURL emite um aviso de campo não suportado, omitindo-o.

## GraphQL no formato v2

Também sem alterar a versão, `Request` aceita o campo opcional `graphql`, com `query` e `variables` como texto, omitido quando a requisição não é GraphQL. Como em `upload`, `body_type` fica `"Nenhum"`, e o aplicativo Python recusa o arquivo por campos extras.

- `query` é texto puro; `{{nome}}` é resolvido como no corpo comum, sem regra de JSON. `variables` segue a regra de corpo JSON, dentro e fora de aspas.
- No envio, o corpo é `{"query": ..., "variables": ...}` em JSON, montado pelo serializador. As variáveis resolvidas precisam ser um objeto JSON e vão como foram escritas, para não mudar números nem a ordem das chaves. Variáveis vazias (ou só com espaços) viram `{}`, de modo que vazio e `{}` enviam o mesmo corpo. O `Content-Type` é `application/json`, salvo se a requisição definir outro.
- GET e HEAD são recusados, porque não levam corpo. Combinar `graphql` com `upload` ou com `body_type` diferente de `"Nenhum"` também é recusado.
- O núcleo confere que as variáveis são um objeto JSON só ao preparar o envio. A janela sinaliza a sintaxe no editor; a prévia e a inspeção resolvem sem validar. A prévia mostra a consulta e as variáveis com os valores mascarados; com um segredo fora de aspas, as variáveis saem como texto, e chaves de nome sensível saem mascaradas.
- A limpeza de credenciais na importação (`strip_request`) trata a consulta e as variáveis como o corpo. A exportação (`sanitize_workspace_for_export`) não altera esses textos, como no corpo JSON: segredos literais neles não são removidos. Na exportação para Insomnia, o corpo GraphQL não é exportado e registra `ExportLoss::GraphQl`. O histórico zera o campo e marca `body_omitted`.
- Diferente de `upload`, `graphql` não recusa campos desconhecidos: eles ficam em `extra` e voltam ao arquivo.

## Importação e reimportação do Postman

Como o caminho textual identifica a pasta, o importador renomeia irmãs homônimas com um sufixo `(2)` e junta com `/` os nomes que conteriam `" / "`. Sem isso, uma pasta herdaria a autenticação e as variáveis de outra. `PostmanImport.notes` é o relatório por item.

Antes de aplicar uma reimportação, `Workspace::find_duplicates` lista requisições com mesmo método, URL, pasta e nome (ou ambientes de mesmo nome) sem alterar o workspace. `Workspace::apply_import` acrescenta só os IDs escolhidos, com IDs novos. As requisições vão para uma coleção nova, que conserva a autenticação e as variáveis importadas; coleções existentes não são mescladas. Pastas vazias não são levadas.
