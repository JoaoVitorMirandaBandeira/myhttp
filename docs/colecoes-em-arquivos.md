# Coleções em arquivos

Exporte o workspace para um diretório versionável e importe-o de volta:

```sh
cargo run --locked -p myhttp-engine -- --workspace workspace.json export-files equipe-api
cargo run --locked -p myhttp-engine -- --workspace workspace-novo.json import-files equipe-api
```

Na janela, **Exportar…** → **Pasta para o Git** grava o mesmo formato, e **Importar…** → **Pasta do Git** lê. A janela exporta o arquivo salvo, não as alterações não salvas. Se a pasta escolhida ainda não é uma exportação, a janela cria a subpasta `myhttp-colecoes` dentro dela, porque o destino precisa ser novo ou já conter um `myhttp.json`. Na importação, a janela lê a pasta escolhida se ela for uma exportação; senão, lê a subpasta `myhttp-colecoes`, se ela existir.

## Layout

```text
equipe-api/
  myhttp.json          formato, versão do layout, ordem das coleções e ambientes, arquivos criados
  colecoes/API/
    colecao.json       dados da coleção e ordem das requisições e pastas da raiz
    Criar.json         uma requisição
    Admin/
      pasta.json       nome, dados da pasta e ordem do conteúdo dela
      Listar.json
  ambientes/Local.json
```

- A pasta da requisição vem do diretório; os nomes dos arquivos não definem ordem.
- Os cabeçalhos herdados ficam em `colecao.json` (campo `headers` da coleção) e em `pasta.json` (campo `headers` da pasta), no mesmo formato de linhas `Nome: valor` da requisição. Sem cabeçalhos, o campo não é gravado. A requisição guarda em `disabled_inherited_headers` os nomes herdados que ela desativa; a lista também não é gravada quando vazia.
- Quando requisições ou pastas de diretórios diferentes estão intercaladas no workspace, `colecao.json` guarda também `request_order` ou `folder_order`, com os IDs.
- Os nomes derivam do nome do item, só com letras, números, `_` e `-`. Os que coincidem, mesmo sem considerar maiúsculas, recebem sufixo do ID.
- Exportar sem alterações não muda nenhum byte. Editar o conteúdo de uma requisição muda só o arquivo dela. Criar, renomear, mover ou excluir muda também as listas, e pode mudar o sufixo de um homônimo.

## Credenciais

O comando aplica antes a mesma limpeza de `secrets sanitize-export`: referências `myhttp-secret://` ficam, credenciais reconhecidas saem, e rascunhos não são exportados. Valores removidos voltam vazios na importação. A limpeza reconhece campos e nomes conhecidos; revise corpos, URLs e variáveis antes de publicar.

A janela usa a mesma limpeza. Antes de gravar, a confirmação mostra onde estavam os valores removidos da exportação, sem mostrar os valores. Uma URL com usuário e senha no nome de uma requisição também sai limpa.

Linhas vazias do texto de cabeçalhos também saem: a limpeza as descarta, e a importação devolve os cabeçalhos sem elas.

## Exportar de novo

O destino precisa ser novo ou já conter um `myhttp.json` desta exportação; um diretório vazio é recusado. Pela janela, quando a pasta escolhida não tem `myhttp.json`, a exportação vai para a subpasta `myhttp-colecoes` dentro dela. Só são substituídos ou removidos os arquivos listados em `files`, sem seguir links simbólicos; antes de alterar qualquer arquivo, a exportação confirma que `files` corresponde ao que as coleções e ambientes do diretório citam (exceto quando `myhttp.json` está marcado `incomplete`). Seus outros arquivos (README, `.git`) ficam intactos; um arquivo seu no caminho de um novo interrompe a exportação. Arquivos listados são sobrescritos pelo conteúdo do workspace: no terminal, traga mudanças do Git com `import-files` antes de exportar. A janela não tem essa etapa e não mescla: a exportação sobrescreve os arquivos listados com o workspace salvo, então faça commit antes.

Os arquivos são preparados em um diretório temporário ao lado do destino. Em caso de erro, a troca é desfeita. Se o processo for encerrado no meio dela, `myhttp.json` fica com `incomplete`: a importação é recusada e uma nova exportação repara o diretório (o temporário `.myhttp-export-*` pode ser apagado).

## Importar

Pelo terminal, a importação grava apenas um workspace novo; o atual e o backup `.v1.bak` não mudam. Ela preserva IDs, ordem e referências e para, sem criar nada, citando o arquivo quando há:

- marcador de conflito do Git ou JSON inválido (com linha e coluna);
- campo ausente, ID repetido, `active_environment` inexistente ou ordem que não cobre os itens;
- arquivo listado e ausente, ou `.json` em `colecoes/` ou `ambientes/` que não está em nenhuma lista;
- lista `files` diferente dos arquivos citados pelas demais listas.

Entradas ocultas e arquivos que não são JSON são ignorados.

Pela janela, a pasta entra como cópia, pela mesma prévia e confirmação das outras importações: coleções, pastas, requisições e ambientes ganham IDs novos e nada existente é substituído. A prévia avisa as configurações do arquivo que não entram, como os perfis OAuth. O ambiente ativo não muda.

Para resolver um conflito, edite o arquivo citado. Em listas como `collections`, `requests` e `files`, normalmente se mantêm as entradas dos dois lados. Se `request_order` ou `folder_order` ficar incompleto após uma mesclagem, apague o campo: vale a ordem das pastas.
