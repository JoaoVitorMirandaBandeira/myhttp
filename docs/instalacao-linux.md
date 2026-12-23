# Instalação no Ubuntu

O pacote `myhttp-desktop` instala a janela Rust do myhttp, que ainda é um protótipo. O ambiente suportado é o Ubuntu 24.04 em x86-64 (amd64), com o pacote gerado também no 24.04.

## Obter o pacote

Na página da [última versão](https://github.com/JoaoVitorMirandaBandeira/myhttp/releases/latest), baixe:

- `myhttp-desktop_<versão>_amd64.deb`
- `myhttp-desktop_<versão>_amd64.dependencias.md`, o inventário de dependências
- `SHA256SUMS`

Para testar uma versão ainda não publicada, use o workflow **Pacote Linux** no GitHub Actions.

Salve os arquivos em uma pasta nova e confira a integridade antes de instalar.

```sh
sha256sum -c SHA256SUMS
```

O checksum detecta arquivo corrompido ou trocado em relação à lista. O pacote não é assinado, então baixe os dois somente deste repositório.

## Instalar

Na pasta do pacote:

```sh
sudo apt install ./myhttp-desktop_*_amd64.deb
```

Procure **myhttp** no menu de aplicativos ou execute `myhttp-desktop`. O pacote instala:

| Caminho | Conteúdo |
| --- | --- |
| `/usr/bin/myhttp-desktop` | executável |
| `/usr/share/applications/myhttp-desktop.desktop` | entrada de menu |
| `/usr/share/pixmaps/myhttp-desktop.png` | ícone |
| `/usr/share/doc/myhttp-desktop/` | `instalacao-linux.md` (este guia), `dependencias.md` (inventário), `licencas.md` (textos das licenças das dependências) e `copyright` (licença MIT do myhttp) |

A janela precisa de um driver Vulkan e, para abrir e salvar arquivos, do portal do ambiente de trabalho. O apt instala os pacotes recomendados por padrão; não use `--no-install-recommends` em um computador de uso normal.

## Atualizar

Baixe os arquivos da versão nova em outra pasta, confira o checksum, feche o myhttp e repita o comando de instalação. O apt substitui a versão anterior.

Para reinstalar um pacote com a mesma versão, acrescente `--reinstall`. Para voltar a uma versão anterior, acrescente `--allow-downgrades`. A versão instalada aparece em `dpkg -s myhttp-desktop`.

## Remover

```sh
sudo apt remove myhttp-desktop
```

O pacote não tem scripts de instalação nem de remoção e não apaga nada da sua pasta pessoal, mesmo com `apt purge`.

## Onde ficam os dados

A janela Rust grava o workspace em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/desktop.json`. Para usar outro arquivo, passe o caminho como primeiro argumento: `myhttp-desktop caminho.json`. Se o arquivo ainda não existe, a janela mostra exemplos em memória e o cria no primeiro salvamento, já com os exemplos.

A gravação acontece quando você usa **Salvar** ou Ctrl+S. São gravados a requisição ou o ambiente da aba atual e a troca de ambiente ativo, se houver. Sem aba aberta, Ctrl+S grava só essa troca. Requisições têm rascunho automático, gravado 2 s após a última edição. Edições em ambientes, coleções e pastas não têm rascunho: sem **Salvar** ou Ctrl+S, se perdem ao fechar. O histórico dos envios reais é gravado à parte, um arquivo por caminho de workspace, em `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/history/`. **Salvar corpo** grava a resposta à parte, no caminho que você escolher.

A janela mostra um erro e não grava se não conseguiu ler o arquivo, se ele mudou no disco depois de aberto ou se a edição tem algo que o formato não representa.

Ao salvar, fica ao lado do workspace um arquivo de trava, `desktop.json.lock`. Se o arquivo aberto estiver no formato v1, o primeiro salvamento o converte para v2 e guarda o original com o sufixo `.v1.bak`. Isso vale para o `workspace.json` do protótipo em Python passado como argumento: depois de convertido, o protótipo não o abre mais.

O pacote em si não cria, não altera e não remove dados. Removê-lo mantém:

- `desktop.json`, ou o arquivo que você passou à janela, e os auxiliares ao lado dele;
- `${XDG_DATA_HOME:-$HOME/.local/share}/myhttp/workspace.json`, o workspace do protótipo em Python;
- os arquivos ao lado dele, como `workspace.json.lock` e `workspace.json.v1.bak`;
- qualquer outro caminho passado ao `myhttp-engine` com `--workspace`;
- credenciais migradas para o cofre do sistema, descritas em `docs/cofre-credenciais.md`.

Faça cópia desses arquivos antes de apagá-los manualmente. O workspace e os backups podem conter credenciais em texto claro. Marcar uma variável como secreta só a mascara na tela; o `desktop.json` é gravado com permissão `0600`.

## Convívio com a instalação pelo código-fonte

`tools/install_desktop.py` instala na sua conta um comando `myhttp` e outra entrada de menu chamada **myhttp**. Os nomes não conflitam com o pacote, mas o menu mostra as duas. Para manter só o pacote:

```sh
rm ~/.local/bin/myhttp
rm "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.myhttp.Prototype.desktop"
rm "${XDG_DATA_HOME:-$HOME/.local/share}/icons/io.github.myhttp.Prototype.png"
```

## Gerar o pacote localmente

Requer Cargo, as bibliotecas de desenvolvimento listadas no workflow, Python 3.11 ou posterior e `dpkg-deb`.

```sh
python3 tools/package_deb.py
```

A saída fica em `target/package/`. Um pacote gerado em um Ubuntu mais novo pode exigir uma glibc que o 24.04 não tem; nesse caso o apt recusa a instalação. Use o pacote publicado na página de versões para distribuir.

Com o mesmo binário, o mesmo repositório, as mesmas ferramentas e o mesmo `SOURCE_DATE_EPOCH` (por padrão, a data do último commit), o pacote sai com os mesmos bytes. Isso não garante que duas compilações do Cargo gerem o mesmo binário. Para reempacotar sem compilar, use `--binary caminho/do/executável`.

## Distribuição

- **Versão:** vem de `prototypes/desktop/Cargo.toml`. Para lançar uma nova, altere o campo `version`, atualize o `Cargo.lock` do protótipo e acione o workflow **Pacote Linux**, que gera e testa o pacote. A publicação da versão no GitHub é manual, feita pelo mantenedor.
- **Inventário:** gerado a cada pacote a partir do `cargo metadata`, com versão e licença declarada de cada crate. Os textos das licenças ficam em `licencas.md` no pacote, agrupados sem repetição, e os crates sem arquivo de texto aparecem com a licença declarada.
- **Licença do projeto:** MIT, declarada nos crates e em `LICENSE` na raiz; o texto da MIT também acompanha o `copyright` do pacote.
- **Responsável por lançamentos:** JoaoVitorMirandaBandeira, também no campo `Maintainer` do pacote (`JoaoVitorMirandaBandeira <JoaoVitorMirandaBandeira@users.noreply.github.com>`).

Em um contêiner Ubuntu 24.04 limpo, o workflow confere instalação, arquivos, entrada de menu, bibliotecas e remoção, e valida no Xvfb com driver Vulkan de software e D-Bus próprio: abrir a janela, buscar, editar, salvar e enviar pelo teclado; importar um comando cURL colado no campo de URL; atualizar o pacote por cima com o apt preservando o workspace byte a byte; e salvar um workspace v1 como v2 com backup `.v1.bak`, restaurá-lo e abri-lo de novo. A escolha de arquivo pelo portal (`Importar…`) e o uso em uma sessão gráfica real com hardware continuam sem validação automatizada.
