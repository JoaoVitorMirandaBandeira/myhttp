# Avaliação: outras plataformas e colaboração hospedada (issue #30)

Status: proposta para decisão do mantenedor. Data: 2026-12-22. Corresponde ao item P3-03 de `docs/backlog.md`.

## Recomendação

Não expandir para macOS ou Windows e não criar recurso hospedado agora. Manter o foco no Linux e fechar o que bloqueia a distribuição atual: a validação com 3 a 5 pessoas (P1-11).

Para colaboração, usar coleções em arquivos com Git. Isso já funciona pela CLI (`docs/colecoes-em-arquivos.md`). Se a resposta à pergunta 2 for que o Git basta, o passo seguinte é expor exportação e importação dessas pastas na janela, que hoje não as oferece (seção 3). Sincronização, mocks e monitores ficam fora: não há demanda registrada nem código para eles.

Motivo: o único uso conhecido é o do mantenedor. Cada plataforma ou serviço novo multiplica o trabalho de teste, cofre e privacidade sem evidência de retorno.

Gatilhos para reabrir (propostas do autor deste documento, inclusive o número de três pessoas, e não dados medidos): três ou mais pessoas, além do mantenedor, pedirem macOS ou Windows; ou equipes relatarem conflitos recorrentes que o Git não resolve.

## 1. Fato e suposição sobre demanda

Fato, informado pelo mantenedor: hoje só ele usa o myhttp. O repositório não tem dado de demanda.

Fatos do repositório:
- `docs/pesquisa-de-mercado.md:3` diz que a evidência é "documental e qualitativa".
- `docs/pesquisa-de-mercado.md:27` exige evidência de uso e estimativa de custo para cada candidato da fase P3.
- `docs/pesquisa-de-mercado.md:34` prevê validar com 3 a 5 usuários. O repositório não registra que isso tenha sido feito.
- A P3-03 depende de P1-11 e P2-04. O backlog não marca nenhum item como concluído (nenhum `- [x]`), então o status delas não se verifica por ele.

Suposições, sem dado: que equipes queiram macOS ou Windows; que precisem de sincronização; que precisem de colaboração em tempo real.

## 2. O que só funciona no Linux

| Aspecto | Linux (hoje) | macOS | Windows |
| --- | --- | --- | --- |
| Instalação | Pacote `.deb` para Ubuntu 24.04 amd64, sem assinatura | Sem pacote; assinatura e notarização a confirmar | Sem pacote; instalador e assinatura a confirmar |
| Cofre | Secret Service via oo7 é o único provedor | Precisa de um `SecretStore` para o Keychain (crate a confirmar) | Idem para o Credential Manager (a confirmar) |
| Janela | GPUI com feature `x11`; atalhos `ctrl-*` | GPUI a confirmar; atalhos precisariam de Cmd | GPUI a confirmar |
| Arquivos privados | Modos 0600 e 0700 via `std::os::unix` | Mesmas chamadas Unix e 0600 (a confirmar) | Sem `mode` (a confirmar); precisaria de outro modelo, e os testes de 0600 não valem |
| Trava | `File::lock` da biblioteca padrão, local ao disco | Igual ao Linux (a confirmar) | Igual ao Linux (a confirmar) |
| Caminho de dados | `XDG_DATA_HOME` ou `HOME`; sem os dois, o salvamento é bloqueado | Caminho próprio (a confirmar) | Caminho próprio (a confirmar) |
| Teste da janela | Xvfb, xdotool, xwd, convert e `/proc` | Sem equivalente no repositório | Sem equivalente no repositório |
| CI | Jobs em `ubuntu-24.04`; pacote só por acionamento manual | Custo de runner a confirmar | Idem |
| Manutenção recorrente | Base atual | Média: um job de CI, um teste de janela, um cofre, caminhos e pacote a mais, e revalidar a cada atualização do GPUI | Grande: o mesmo, mais permissões sem 0600, instalador e teste sem as ferramentas X11 |

Fontes da tabela:
- Pacote: `tools/package_deb.py:27-29`; `docs/instalacao-linux.md:3`, `:19`.
- Cofre: `crates/myhttp-secrets/src/store.rs:162-266`. O motor o usa em `crates/myhttp-engine/src/main.rs:474` e `:522`. A janela o usa em `prototypes/desktop/src/store/vault.rs:70-75` e `:157`. `SecretResolver::system()` fixa o Linux em `store.rs:328-333`.
- Janela: feature `x11` em `prototypes/desktop/Cargo.toml`. Atalhos em `prototypes/desktop/src/main.rs:572-593`; o modificador `platform` é ignorado em `:577`; `app_id` em `:2549`.
- Unix: `crates/myhttp-core/src/persistence.rs:4`; `crates/myhttp-history/src/file.rs:6`; `crates/myhttp-secrets/src/migration.rs:6-7`; `crates/myhttp-engine/src/collection.rs:6` e `:19` (sinal); `prototypes/desktop/src/network.rs:9` e `:459-472`. Testes de 0600: `crates/myhttp-core/tests/workspace.rs:84-102`.
- Trava: `crates/myhttp-core/src/persistence.rs:219-228`; `docs/arquitetura-rust.md:7`.
- Caminho: `prototypes/desktop/src/store.rs:1062-1075` e `:1098-1105`.
- Teste: `tools/smoke_desktop.py:46-47`, `:242-250` (`/proc`), `:569-574`.
- CI: `.github/workflows/tests.yml` e `.github/workflows/pacote.yml`.

O Wayland foi validado só em uma máquina de referência, com AT-SPI (`docs/arquitetura-rust.md:17`). O Orca e uma sessão X11 dedicada não foram validados (`:39`).

## 3. Estimativa de trabalho (ordem de grandeza, sem medição)

Estas faixas são julgamento do autor, não medição. Não há histórico de velocidade no repositório.

- **Pequeno:** deixar o núcleo e o motor compilarem sem `std::os::unix`. São quatro arquivos de produção: `persistence.rs`, `history/file.rs`, `secrets/migration.rs` e `engine/collection.rs`. O que trava é decidir o modelo de arquivo privado no Windows, e as duas aberturas de diretório para `sync_all` em `persistence.rs:129` e `:182`, que podem se comportar de outro modo (a confirmar). O cofre fica fora dessa faixa.
- **Pequeno a médio:** exportar e importar pastas de coleção na janela, reaproveitando `crates/myhttp-core/src/files.rs`. Exige escolha de pasta e tratamento de conflito na tela. Só faz sentido se o Git bastar (pergunta 2).
- **Médio:** macOS na janela. Envolve GPUI (a confirmar), atalhos com Cmd, um `SecretStore` para o Keychain, caminho de dados, pacote e assinatura (a confirmar) e um teste de janela que não dependa de Xvfb.
- **Grande:** Windows na janela, com cofre, instalador, permissões e teste de janela sem as ferramentas X11. Recurso hospedado é grande por outro motivo: servidor, contas, resolução de conflitos e obrigações de privacidade e operação (seção 6).

## 4. Sincronização, mocks e monitores

**Sincronização.** Sem demanda registrada. O `README.md:36` lista sincronização entre os recursos para versões futuras. O que sairia da máquina:
- o workspace. Credenciais que não passaram por "Guardar no cofre" nem pela migração ficam em texto claro no `desktop.json` (`docs/cofre-credenciais.md:5`; `docs/instalacao-linux.md:72`);
- o histórico, com URLs enviadas, ambiente e status (`docs/historico.md:5`). Se a URL revelar um valor de autenticação, a entrada guarda a URL do workspace (`:13`);
- cookies, proxy e certificados, que ficam em arquivo separado (`prototypes/desktop/src/network.rs:1`, `:285-303`).

Convivência com dados locais: as referências `keyring/` apontam para o cofre da máquina (`docs/cofre-credenciais.md:11`). O valor não acompanha o arquivo, então cada máquina precisaria recadastrar a credencial (a confirmar com um uso real). A janela nunca mescla: recusa sobrescrever arquivo alterado por fora (`docs/arquitetura-rust.md:43`). Um conflito de sincronização teria de ser resolvido por outro caminho.

**Mocks.** Não há código: a busca por "mock" e "monitor" em `crates/` e em `prototypes/desktop/src/` não encontrou nada. O termo aparece só no planejamento (`docs/pesquisa-de-mercado.md:27`, `docs/backlog.md:296`). Um mock local não tira dados da máquina. Um mock hospedado publicaria as respostas de exemplo, que podem conter dados reais se alguém colar uma resposta.

**Monitores.** Sem servidor, dá para aproximar com `run` agendado em CI ou cron e relatórios JSON ou JUnit (`docs/execucao-de-colecoes.md:38-44`). Limites: não há alerta, não há progresso (`:205`), não há scripts nem cookies entre etapas (`:204`), e o comando só trata SIGINT (`:206`). O agendamento não está testado no repositório. Um monitor hospedado precisaria do workspace e das credenciais na nuvem. Em CI, `myhttp-secret://env/NOME` mantém o segredo fora do arquivo (`docs/cofre-credenciais.md:12`).

## 5. Colaboração por Git, sem servidor

Atende:
- diffs pequenos: editar uma requisição muda só o arquivo dela (`docs/colecoes-em-arquivos.md:27`);
- conflitos citados por arquivo, com diagnóstico na importação (`:41-50`);
- credenciais reconhecidas saem na exportação, e as referências ao cofre ficam; valores removidos voltam vazios na importação (`:31`);
- nomes de arquivo mais portáteis: descarta acentos combinantes (`crates/myhttp-core/src/files.rs:347`) e bloqueia nomes de dispositivo como CON e NUL (`:368`).

Não atende, ou atende com limite:
- na janela, não há exportação nem importação dessas pastas (busca em `prototypes/desktop/src` sem resultado). Só a CLI faz isso (`crates/myhttp-engine/src/main.rs`);
- a importação só cria um workspace novo e não mescla (`docs/colecoes-em-arquivos.md:41`). Mesclar é manual, e `request_order` incompleto precisa ser apagado (`:50`);
- rascunhos não são exportados (`:31`);
- credenciais que não são reconhecidas passam. O corpo JSON e o de texto não são verificados (`docs/cofre-credenciais.md:72`).

## 6. Privacidade e operação

Pré-requisitos antes de qualquer serviço hospedado:
- inventário dos dados que sairiam (seção 4), incluindo as credenciais em texto claro que a migração ainda não tirou do arquivo;
- criptografia em trânsito e em repouso, retenção, exclusão, controle de acesso do operador, resposta a incidentes e local de armazenamento;
- base legal, como a LGPD, a confirmar com quem entende do assunto;
- custo e disponibilidade do serviço: não medidos.

Pré-requisitos já pendentes no Linux, que valem antes de qualquer distribuição:
- o pacote não é assinado (`docs/instalacao-linux.md:19`), e abrir, importar e enviar em máquina limpa ainda não foram validados (`:103`). A validação do pacote em Ubuntu limpo está em andamento (issue #12).

## 7. Tabela dos critérios da issue

| Critério da issue | Onde o documento atende |
| --- | --- |
| Comparar instalação, cofre, suporte de interface e custo de manutenção por plataforma | Seção 2 (tabela) e seção 3 (faixas) |
| Levantar demanda por sincronização, mocks e monitores e como convive com dados locais | Seções 1 e 4 |
| Documentar a decisão e os pré-requisitos de privacidade e operação | Recomendação e seção 6 |
| Verificar se expandir para macOS, Windows ou recursos hospedados se justifica | Recomendação e seção 3 |
| Levantar no código o que só funciona no Linux | Seção 2 |
| Dizer até onde coleções em arquivos com Git atendem colaboração sem servidor | Seção 5 |

## 8. A confirmar

- suporte do GPUI a macOS e Windows, e o comportamento de `platform` e de `ctrl-*` fora do Linux;
- crates de acesso ao Keychain e ao Credential Manager, e se o `oo7` funciona fora do Linux (o comentário em `prototypes/desktop/Cargo.toml` só fala do Linux);
- assinatura, notarização, instalador e custo de runners de CI em macOS e Windows;
- caminho padrão de dados em macOS e Windows;
- comportamento de `File::lock` e de `File::open` em diretórios fora do Linux;
- obrigações de privacidade e de operação para um serviço hospedado;
- se P1-11 e P2-04 já foram feitas: o backlog não marca nenhum item, e o repositório não registra a validação com usuários.

## 9. Perguntas para o mantenedor

1. Há alguém concreto, além de você, que pede macOS ou Windows? Quantas pessoas?
2. Para colaborar, basta o Git, ou você aceitaria operar um serviço com dados de terceiros?
