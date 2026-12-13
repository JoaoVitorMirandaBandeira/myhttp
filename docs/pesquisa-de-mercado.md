# Pesquisa de mercado e direção do myhttp

O myhttp é um cliente HTTP desktop para quem alterna entre APIs locais, homologação e produção durante o desenvolvimento. O primeiro objetivo é abrir rapidamente, importar coleções existentes e explicar o que foi enviado e como o servidor respondeu. A evidência desta pesquisa é documental e qualitativa. Tempo de abertura, consumo de memória e preferência dos usuários ainda precisam ser medidos.

## Referências e implicações

| Referência | Prática observada | Aplicação ao myhttp |
| --- | --- | --- |
| Postman | Coleções e pastas agrupam requisições, permitem compartilhar variáveis e herdar autenticação. O console mostra informações para diagnosticar envios e o runner reaproveita coleções. | Árvore navegável, origem explícita da autenticação, representação mascarada da requisição efetiva e automação sobre o mesmo modelo. [Coleções](https://learning.postman.com/docs/collections/use-collections/create-collections) · [Autenticação](https://learning.postman.com/docs/use/send-requests/authorization/specifying-authorization-details/) · [Console](https://learning.postman.com/docs/use/send-requests/response-data/troubleshooting-api-requests/) · [Runner](https://learning.postman.com/docs/postman-cli/postman-cli-collections/postman-collection-run/) |
| Insomnia | Organiza requisições por coleção, oferece ambientes em diferentes níveis e traz opções de armazenamento local e Git. A documentação descreve importação de formatos externos. | Seleção de ambiente sempre visível, precedência previsível, migração com relatório e persistência local. [Requisições](https://developer.konghq.com/insomnia/requests/) · [Ambientes](https://developer.konghq.com/insomnia/environments/) · [Armazenamento](https://developer.konghq.com/insomnia/storage/) · [Importação](https://developer.konghq.com/insomnia/import-export/) |
| Bruno | Trata a coleção como arquivos que a equipe pode versionar e tem execução por CLI. | Projetar um formato legível e com diffs pequenos depois que o modelo estiver estável. Compartilhar o motor entre janela e CLI. [Colaboração](https://docs.usebruno.com/git-integration/overview) · [CLI](https://github.com/usebruno/bruno-docs/blob/main/v3/bru-cli/quick-start.mdx) |
| OpenAPI | Descreve paths, operações, exemplos, parâmetros, servidores e esquemas de segurança em um contrato estruturado. | Importar operações com relatório de construções sem suporte, sem inventar credenciais ou resolver referências pela rede durante a importação padrão. [Especificação](https://spec.openapis.org/oas/v3.1.1.html) |

O Postman e o Insomnia documentam formas de separar valores sensíveis dos dados compartilháveis. O myhttp deve incorporar essa distinção antes de oferecer exportação frequente ou versionamento de coleções. [Segurança no Postman](https://learning.postman.com/docs/administration/security/developer-security/) · [Ambientes privados do Insomnia](https://developer.konghq.com/insomnia/environments/)

## O que a tela real mostrou

O teste do usuário confirmou a abertura da GUI, o carregamento da coleção e a chegada de uma resposta HTTP 401 em 213 ms. A URL exibiu uma referência de variável e a tela mostrou “Sem ambiente”. O corpo da resposta e a origem da autenticação não estavam visíveis naquela aba. A captura não identifica a razão do 401. O produto precisa mostrar o método de autenticação efetivo, onde foi definido, quais nomes de variáveis foram resolvidos, o corpo retornado pelo servidor e a diferença entre uma falha de conexão e uma resposta HTTP.

Problemas de uso observáveis na captura incluem pouca distinção entre a edição da requisição e a inspeção da resposta, baixa diferenciação dos métodos na lista, campo de método sem seletor visível e grandes áreas vazias sem contexto quando abas estão vazias. O redesenho deve testar layouts lado a lado em telas largas e empilhado em telas menores, incluindo navegação por teclado e escala de 200%.

## Fases

1. **P0 · Base utilizável**. Núcleo Rust e migração do workspace, interface desktop, diagnóstico HTTP, importância de atalhos, editor, ambientes, autenticação, cofre de segredos, qualidade e pacote Linux.
2. **P1 · Migração e uso diário**. Interoperabilidade com Postman, Insomnia, cURL e OpenAPI, payloads comuns, OAuth, opções de rede, navegação, histórico, busca e inspeção dos resultados.
3. **P2 · Automação e colaboração**. Runner, asserções, extração de valores, CLI para CI e coleções versionáveis.
4. **P3 · Descoberta**. Demanda por gRPC, WebSocket, GraphQL, colaboração hospedada, mocks, monitores e outras plataformas. Cada candidato exige evidência de uso e estimativa de custo.

## Metas iniciais de validação

- Uma pessoa deve conseguir abrir o app, importar uma coleção, selecionar um ambiente, enviar a primeira requisição e diagnosticar um 401 usando uma API local de teste.
- Medir tempo até a janela interativa e pico de RSS em inicialização fria e quente, com workspace vazio e com uma coleção grande. Registrar hardware, distribuição, pacote, volume e p50/p95. Definir orçamento numérico depois da primeira medição reproduzível.
- Verificar migração com fixtures sintéticas que cubram autenticação herdada, variáveis repetidas, scripts, campos desativados e pastas aninhadas. Contabilizar conversões parciais e comparar os resultados de requisições enviadas a um servidor de teste.
- Validar o fluxo com 3 a 5 usuários do Postman ou Insomnia antes de fechar a primeira versão estável. Medir tempo até a primeira resposta e registrar os pontos em que precisaram de ajuda.
