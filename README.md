# myhttp

Cliente HTTP de desktop para Linux, focado em criar, repetir e inspecionar requisições. O desenvolvimento segue em Rust. O protótipo em Python, GTK 4 e curl serve como referência durante a migração. As coleções ficam na máquina e o aplicativo abre sem login.

## Abrir o protótipo no Ubuntu

Requer Ubuntu 24.04 ou posterior, Python 3 com PyGObject, GTK 4 e curl 8.4 ou posterior. Execute no terminal da sessão gráfica.

```sh
./run
```

Se alguma dependência estiver faltando, instale-a com `sudo apt install python3-gi gir1.2-gtk-4.0 curl`.

## Testar uma requisição

Suba um servidor local em outro terminal a partir da pasta do projeto.

```sh
/usr/bin/python3 -m http.server 8080 --bind 127.0.0.1 --directory tests
```

Abra o myhttp, deixe o método como `GET` e envie para `http://127.0.0.1:8080/`. A resposta deve mostrar HTTP 200, o tempo, o tamanho do corpo e a listagem dos arquivos de teste.

- **Ctrl+Enter** envia a requisição. **Ctrl+S** salva na coleção. **Ctrl+N** abre um rascunho.
- A aba **Cabeçalhos** usa uma linha `Nome: valor` para cada cabeçalho. **Parâmetros** e o corpo de tipo **Formulário** usam uma linha `nome=valor` por campo. Para JSON e texto, cole o conteúdo diretamente em **Corpo**.
- Use **Importar Postman** para abrir um JSON de coleção v2.1 ou um ambiente exportado. A coleção aparece na barra lateral, com os caminhos das pastas acima dos nomes das requisições. A importação informa quando encontra scripts, tipos de autenticação ou corpos que ainda estão fora do escopo.
- Em **Ambientes** e **Editar coleção**, informe variáveis como um objeto JSON com valores de texto. Use-as na URL, no corpo, nos cabeçalhos e na autenticação com `{{nome}}`. O ambiente ativo prevalece quando a coleção define a mesma variável.
- A resposta tem abas de corpo formatado, corpo original e cabeçalhos. É possível copiar a aba e salvar o corpo completo de uma resposta aceita.
- O botão de painel dividido alterna entre os layouts empilhado e lado a lado. Respostas HTTP 401 e 403 destacam o ambiente e o esquema usados no envio, com acesso direto ao corpo retornado.

## Dados e compatibilidade

O workspace usa um JSON versionado em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/workspace.json`, com gravação por substituição atômica e permissão de arquivo `0600`. Tokens, senhas e valores de ambientes salvos ficam nesse arquivo em texto claro. O curl recebe URL e cabeçalhos por stdin e usa a validação TLS padrão do sistema. Cada envio tem timeout de 30 segundos. Redirecionamentos aparecem como respostas 3xx. A prévia tem limite de 512 KiB e a resposta completa aceita até 16 MiB.

A primeira versão cobre HTTP e HTTPS, cabeçalhos, parâmetros, corpo JSON/texto/formulário, Bearer, Basic e API key. Scripts de coleção, multipart, OAuth, cookies persistentes, sincronização e histórico ficam para versões futuras.

A janela Rust tem um pacote `.deb` para Ubuntu 24.04. Veja [como instalar, atualizar e remover](docs/instalacao-linux.md).

## Desenvolvimento

O [estudo de mercado](docs/pesquisa-de-mercado.md) reúne as referências de Postman, Insomnia, Bruno e OpenAPI. O [backlog](docs/backlog.md) detalha prioridades, dependências e critérios de aceite. A [arquitetura](docs/arquitetura-rust.md) descreve a migração. A [referência de desempenho](docs/desempenho.md) registra os comandos de smoke e benchmark do motor. A [especificação de design](docs/design/workspace.md) define a nova área de trabalho.

### Janela em Rust

Para instalar o **myhttp** com ícone no menu de aplicativos do Linux, execute na raiz do repositório com Python 3 e Cargo disponíveis:

```sh
python3 tools/install_desktop.py
```

O comando instala para a sua conta e pode ser repetido para atualizar o executável. Depois, procure **myhttp** no menu de aplicativos. Na janela, arraste a barra de título para mover e as bordas ou os cantos para redimensionar.

Também é possível abrir a janela pelo terminal em uma sessão gráfica Linux:

```sh
CARGO_TARGET_DIR=target/desktop-prototype cargo run --locked --manifest-path prototypes/desktop/Cargo.toml
```

Para detalhes de uso, workspace, variáveis, autenticação, painel de 401 e 403, atalhos e limites, veja o [guia da janela Rust](docs/guia-janela-rust.md).

Dados falsos em português: `{{faker.nome}}`, `{{faker.cpf}}` e outras 46 chaves geram valores novos a cada envio, na URL, nos cabeçalhos e no corpo; a lista está na [seção Dados falsos do guia](docs/guia-janela-rust.md#dados-falsos).

Na árvore lateral, crie coleções, pastas e requisições e use o menu de contexto para renomear, duplicar, mover, reordenar ou excluir. Abra requisições, ambientes e configurações de coleção ou pasta em abas. Edite parâmetros e cabeçalhos na tabela ou use **Edição em lote**. Em **Ambientes**, edite as variáveis de cada ambiente e escolha o ativo; em **Autorização** da requisição e em **Variáveis e autenticação** de coleções e pastas, escolha Herdar, Bearer, Basic ou API key no cabeçalho ou na URL. Clique em **Enviar**. No modo HTTP real, o envio vai para o **Histórico**, sem corpo nem credenciais; dali é possível filtrar, abrir uma cópia para revisão em uma aba nova, apagar e ajustar a retenção. Em uma janela larga, use **Lado a lado** no rodapé. Em janelas estreitas, os painéis ficam empilhados e o trilho abre as seções.

Por padrão, o workspace fica em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/desktop.json`. Sem esse arquivo, a janela abre com a coleção de exemplos **Demo API** e os ambientes **Local** e **Produção**, e grava no primeiro salvamento. O modo de simulação continua disponível e vem selecionado. No modo de simulação, **Consultar conta** retorna 200 com **Local**; **Produção** não define `token` e mostra erro de variável, como acontece sem ambiente. Alterne para **Modo: HTTP real** na barra superior para enviar a uma URL de verdade, como `http://127.0.0.1:8080/`, com o método e os campos que precisar. A janela mostra status, versão HTTP, cabeçalhos e corpo. Use **Ctrl+Enter** para enviar ou cancelar e **Ctrl+N** para criar um rascunho. **Cancelar** interrompe o envio, e **Salvar corpo** grava a resposta completa quando ela cabe no limite do transporte.

### Núcleo e ferramentas Rust

O workspace Cargo inclui o núcleo de preparação de requisições e o executável `myhttp-engine`. Os comandos `inspect` e `check` leem os formatos v1 e v2 sem gravar nem enviar tráfego. `send` envia uma requisição e `run` executa uma coleção com asserções e relatórios para CI, como descrito em [docs/execucao-de-colecoes.md](docs/execucao-de-colecoes.md). Para testar com uma fixture sintética:

```sh
cargo test --workspace --locked
cargo run --locked -p myhttp-engine -- \
  --workspace crates/myhttp-core/tests/fixtures/workspace-v1.json check request
```

Para guardar as evidências do smoke test e medir o motor em release:

```sh
cargo build --locked --release -p myhttp-engine
/usr/bin/python3 tools/smoke.py target/release/myhttp-engine evidence
/usr/bin/python3 tools/benchmark.py target/release/myhttp-engine \
  --json evidence/benchmark.json --markdown evidence/benchmark.md
```

O smoke test usa um servidor efêmero em loopback e grava `evidence/smoke.json`. O benchmark e os limites da medição estão descritos em [docs/desempenho.md](docs/desempenho.md).

### Migrar um workspace para v2

Feche o protótipo antes de migrar. Faça o primeiro ensaio com uma cópia local do workspace:

```sh
cargo run --locked -p myhttp-engine -- --workspace /caminho/da/copia.json migrate
```

O comando grava o backup `copia.json.v1.bak` com os bytes originais e substitui a cópia atomicamente pela versão 2. Repetir o comando sobre o mesmo arquivo v2 mantém os arquivos existentes. Para recuperar a versão anterior, use o backup como arquivo v1 ou copie-o para o caminho do workspace com o aplicativo fechado.

O protótipo aberto por `./run` exige um arquivo v1. O workspace e seus backups podem conter credenciais e ficam com permissão `0600` quando gravados pelo migrador.

### Referências ao cofre em arquivos importados

Os importadores de Postman, Insomnia, OpenAPI e cURL do motor em Rust removem as referências `myhttp-secret://` que vierem no arquivo, porque o envio mandaria o valor local ao endereço definido por quem o escreveu. O relatório diz onde estavam, sem repetir o nome. Só a referência sai do texto; uma linha de cabeçalho, parâmetro ou formulário que fique sem nome é removida. Isso vale também ao reimportar um arquivo exportado por você: refaça as referências depois. Nomes de requisições, pastas, coleções e ambientes não são alterados, pois não são resolvidos no envio. Abrir um workspace existente não muda nada. O **Importar Postman** do protótipo em Python não faz essa limpeza: revise o arquivo antes de importar por ele.

### Importar um arquivo do Postman

A opção `import-postman` cria um workspace v2 novo a partir de uma coleção Postman v2.1 ou de um ambiente exportado. Indique um caminho de destino que ainda não exista.

```sh
cargo run --locked -p myhttp-engine -- --workspace /caminho/workspace-novo.json import-postman postman.json
```

Coleções mantêm a hierarquia de pastas, variáveis, cabeçalhos e os modos de autenticação (Bearer, Basic e API key) e de corpo (JSON, texto e urlencoded) suportados pelo núcleo. Corpos XML, HTML e JavaScript ganham o `Content-Type` correspondente quando a requisição não define um. A autenticação e as variáveis da coleção e das pastas continuam nelas: requisições sem `auth` herdam e `noauth` fica como Nenhuma. Ao importar um ambiente em um workspace novo, ele se torna o ambiente ativo.

O comando lista, por item, o que não foi importado ou foi ajustado: scripts (nunca executados), autenticações sem suporte (definidas como Nenhuma), corpos form-data, binários e GraphQL, exemplos de resposta, variáveis e corpos desativados e pastas renomeadas. Cabeçalhos, parâmetros e campos de formulário desativados são mantidos como linhas começadas por `# `, que não são enviadas. O relatório não mostra valores de campos. Os valores importados ficam no arquivo com permissão `0600`.

### Importar e exportar no Insomnia

Só a exportação JSON v4 do Insomnia é aceita; o YAML v5 é recusado. Como na importação do Postman, o destino precisa ser um arquivo novo.

```sh
cargo run --locked -p myhttp-engine -- --workspace /caminho/workspace-novo.json import-insomnia insomnia.json
cargo run --locked -p myhttp-engine -- --workspace /caminho/workspace.json export-insomnia > insomnia.json
```

Cada workspace vira uma coleção, com pastas, variáveis e autenticação Bearer, Basic e API key. O ambiente base vira as variáveis da coleção, e cada subambiente vira um ambiente; ele só fica ativo se for o único. `{{ _.nome }}` vira `{{nome}}`. Tags `{% %}` ficam como texto e nunca são executadas. O relatório lista o que foi ignorado ou ajustado. No myhttp o ambiente vence a pasta; nomes definidos nos dois são informados, e vale conferir o valor usado em cada ferramenta.

A exportação escreve o JSON no stdout e as perdas no stderr. Credenciais de autenticação e variáveis, cabeçalhos e parâmetros reconhecidos como sensíveis são sempre removidos. Em autenticação, um `auth_value` formado só por `{{variáveis}}`, com ou sem `Bearer`/`Basic`, é preservado; valores literais ou mistos saem vazios e a variável citada continua sujeita às regras de limpeza. Em variáveis de nome sensível, referências como `{{senha}}` também saem vazias. O corpo JSON e o de texto, o caminho das URLs e variáveis com outros nomes **não** são verificados: revise o arquivo antes de compartilhar. `export-insomnia` e `secrets sanitize-export` repetem esse aviso no stderr.

### Referência do protótipo

- `myhttp/core.py` modela requisições, variáveis, importação e persistência sem depender do GTK.
- `myhttp/transport.py` chama o curl e prepara a prévia da resposta.
- `myhttp/window.py` coordena o editor e a resposta. O envio e a formatação rodam fora da thread da interface.

```sh
/usr/bin/python3 -m unittest discover -s tests -v
```

O teste HTTP usa um servidor efêmero em loopback. O teste da janela requer uma sessão gráfica. O workflow do GitHub Actions usa Xvfb e exige os dois testes de integração.

Para revisar as issues antes de publicar, use `/usr/bin/python3 tools/publish_backlog.py --dry-run`. O modo `--repo dono/nome` usa uma sessão autenticada do GitHub CLI para publicar no repositório indicado.

## Licença

O myhttp é distribuído sob a licença MIT, em [LICENSE](LICENSE). As dependências mantêm suas próprias licenças, listadas no inventário e nos textos incluídos no pacote Linux.
