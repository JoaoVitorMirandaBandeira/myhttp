# Desempenho e matriz de testes do motor

Este documento registra a referência de desempenho do executável `myhttp-engine` e como reproduzir os smoke tests do motor e da janela Rust.

## Como rodar

Compile o motor em release e execute o smoke test (servidor efêmero em `127.0.0.1`, diretório temporário e coleção Postman sintética):

```sh
cargo build --locked --release -p myhttp-engine
/usr/bin/python3 tools/smoke.py target/release/myhttp-engine evidence
```

O comando grava `evidence/smoke.json` com cada etapa (`import-postman`, `saved-file`, `inspect`, `check` e `send-401`), resultado e duração, sem valores do arquivo sintético. A importação verifica permissão `0600` do workspace v2; `send-401` confirma uma resposta HTTP 401 pelo motor, não um erro de rede.

O cancelamento não tem comando na CLI. O CI executa o teste de regressão existente em `crates/myhttp-transport/tests/transport.rs` e guarda a saída em `evidence/cancelamento.txt`:

```sh
cargo test --locked -p myhttp-transport --test transport \
  timeout_and_cancellation_pre_and_mid_flight -- --nocapture
```

O benchmark padrão gera workspaces v2 sintéticos com 100, 1.000 e 10.000 requisições, executa `inspect` e `check` 10 vezes por tamanho e registra tempo p50/p95 e pico de RSS. Ele exige `/usr/bin/time` do pacote `time` (`sudo apt-get install -y time`) e sai com erro claro se o comando não existir.

O tempo é medido em execuções diretas do motor, sem incluir o custo de nenhum intermediário. O pico de RSS é medido em execuções separadas através de `/usr/bin/time -f %M` (GNU time), que faz o fork do motor e reporta o `ru_maxrss` do processo filho. Medir `ru_maxrss` diretamente de um filho criado pelo Python daria o pico do próprio processo Python, porque no Linux esse valor sobrevive ao `fork`/`exec` (inclusive no `posix_spawn`).

```sh
/usr/bin/python3 tools/benchmark.py target/release/myhttp-engine \
  --json evidence/benchmark.json --markdown evidence/benchmark.md
```

Use `--sizes` e `--runs` para mudar os parâmetros. O JSON guarda as amostras individuais, o ambiente, o tamanho dos arquivos e o método de medição de RSS; o Markdown resume a tabela.

## Resultados medidos nesta máquina

Ambiente: Pop!_OS 26.04 LTS, kernel 7.2.15-76070215-generic, 13th Gen Intel(R) Core(TM) i5-13420H (12 processadores lógicos), 23.729,8 MiB de memória total, pacote `myhttp-engine 0.2.0`, rustc 1.100.1 (20ddd0171 2026-11-25). Workspaces sintéticos com 41.302, 413.004 e 4.148.006 bytes.

| Requisições | Comando | p50 (ms) | p95 (ms) | Pico RSS (MiB) |
| ---: | --- | ---: | ---: | ---: |
| 100 | inspect | 1,37 | 1,80 | 5,13 |
| 100 | check | 2,19 | 2,49 | 6,53 |
| 1.000 | inspect | 3,23 | 4,04 | 5,72 |
| 1.000 | check | 3,78 | 4,62 | 6,95 |
| 10.000 | inspect | 20,06 | 22,76 | 13,37 |
| 10.000 | check | 19,97 | 30,68 | 13,33 |

O pico de RSS é o maior `ru_maxrss` do motor entre as 10 execuções medidas por GNU time; o tempo é medido em execuções separadas, diretamente no processo filho do motor, sem o custo do intermediário. O tempo inclui criação do processo, leitura/validação do workspace e, em `check`, a preparação da última requisição. `inspect` não grava arquivo nem envia tráfego.

## Limites

- Os números acima medem o motor de linha de comando (`myhttp-engine`). Para a janela GPUI (`prototypes/desktop`), `tools/smoke_desktop.py` tem três modos no Xvfb: `smoke` (abre o binário real com workspace v2 sintético, arquivo ausente e arquivo corrompido intacto, falha se a janela continuar vazia até o prazo e grava `smoke-desktop.json` e capturas PNG), `benchmark` (mede tempo p50/p95 e RSS no primeiro quadro com conteúdo em 100, 1.000 e 10.000 requisições, gravando `benchmark-desktop.json` e `benchmark-desktop.md`) e `keyboard`.
- O modo `keyboard` exige `xdotool` (instalado no job `desktop`) e percorre só com teclado, em escala 100% e 200% (`GPUI_X11_SCALE_FACTOR=1` e `2`), busca e abertura de uma requisição sintética, troca de URL, salvamento e envio ao servidor HTTP local do teste. Ele grava `teclado-desktop.json` e uma captura PNG por etapa e escala, conferindo no arquivo que a URL nova foi salva e que digitar letras de atalho no campo não dispara atalho.
- Os números são desta máquina e desta compilação; não são orçamento garantido para outra distribuição, CPU ou modo de energia.
- O smoke test cobre importação, salvamento `0600`, abertura (`inspect`/`check`) e resposta 401. Cancelamento é coberto pelo teste Rust referenciado acima, não por um comando novo na CLI.
- O benchmark depende de `/usr/bin/time` (pacote `time`); o CI instala o pacote nos jobs `linux` e `rust`.
- O servidor do smoke e o benchmark usam somente dados sintéticos em loopback; nenhuma credencial real é gravada nas evidências.

O workflow `.github/workflows/tests.yml` mantém os jobs `linux`, `rust` e `desktop`. O job `rust` executa o smoke test do motor, a evidência de cancelamento e o benchmark da CLI, publicando `evidencias-rust`. O job `desktop` executa formatação, Clippy, testes, `tools/smoke_desktop.py smoke` e `tools/smoke_desktop.py keyboard` com o binário de depuração em todo PR, e executa a compilação release e `tools/smoke_desktop.py benchmark` apenas em `push` na `main` e em `workflow_dispatch`, com Xvfb e Vulkan por software (`mesa-vulkan-drivers`), publicando `evidencias-desktop` mesmo em caso de falha.
