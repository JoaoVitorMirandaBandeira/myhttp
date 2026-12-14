# Backlog do myhttp

As prioridades representam a ordem proposta de entrega, com P0 como base da primeira versão. Cada item tem um resultado observável e dependências por código. O [estudo de mercado](pesquisa-de-mercado.md) e a [arquitetura Rust](arquitetura-rust.md) explicam o recorte.

### P0-01 Consolidar o núcleo Rust e a migração do workspace

Separar modelos, preparação, importação e persistência. Ler o JSON v1 e migrar com backup recuperável antes de gravar em uma versão nova.

- [ ] Arquivos v1 válidos preservam IDs, coleções, pastas, ambientes, autenticação e rascunhos persistidos.
- [ ] Versões desconhecidas e migrações interrompidas preservam o arquivo anterior.
- [ ] Testes cobrem idempotência, recuperação e equivalência da requisição efetiva.

### P0-02 Implementar o motor HTTP compartilhado em Rust

Comparar transporte Rust com o comportamento atual do curl antes de definir o backend. Expor resultado estruturado para UI e CLI.

- [ ] Servidor local verifica HTTP/1.1 e HTTP/2, cabeçalhos repetidos, redirects, timeout, cancelamento e limite do corpo.
- [ ] TLS verifica certificados por padrão e falhas de rede preservam a categoria do erro.
- [ ] Envio e leitura da resposta não bloqueiam a thread da interface.

Depende de P0-01.

### P0-03 Prototipar a janela Rust e escolher GPUI ou GTK

Construir uma janela mínima com editor, coleções e resposta. Usar o mygui como referência técnica de GPUI.

- [ ] Documentar abertura, RSS, binário, escala, teclado, tema, leitores de tela e dependências de pacote.
- [ ] Fluxo básico funciona em Wayland e X11, ou a limitação fica reproduzida e registrada na comparação.
- [ ] Decisão registra medidas, riscos e critérios de troca.

### P0-04 Redesenhar a área de trabalho de requisições

Priorizar a URL e Enviar, dar hierarquia visível a coleção, requisição e resposta, e destacar o ambiente ativo. A [especificação de design da área de trabalho](design/workspace.md) define layout, tokens, estados e critérios de aceite.

- [ ] Divisão redimensionável oferece layout lado a lado em tela larga e empilhado em janela estreita.
- [ ] Estados vazio, envio, cancelamento, sucesso e erro são distinguíveis por texto e contraste.
- [ ] Fluxo principal pode ser percorrido pelo teclado a 100% e 200% de escala.

Depende de P0-03.

### P0-05 Melhorar parâmetros, cabeçalhos e corpos

Trocar edição exclusiva em texto por linhas editáveis e manter opção de colar em lote.

- [ ] Pares repetidos, valores vazios e itens desativados fazem round-trip sem perda.
- [ ] Método tem seletor e aceita verbos personalizados válidos.
- [ ] JSON tem indentação, formatação e diagnósticos. Variáveis permanecem editáveis e a validação explica erros após a resolução.

Depende de P0-01 e P0-04.

### P0-06 Organizar coleções, pastas e rascunhos

Oferecer árvore recolhível, busca e abas independentes de edição.

- [ ] Criar, renomear, duplicar, mover e excluir atualiza a árvore e mantém IDs e ordem.
- [ ] Rascunhos têm indicador de alterações e podem ser recuperados após reiniciar.
- [ ] Atalhos e menu de contexto alcançam as ações equivalentes.

Depende de P0-01 e P0-04.

### P0-07 Tornar ambientes e variáveis inspecionáveis

Modelar variáveis por escopo e inspecionar quais contribuem para cada requisição.

- [ ] A precedência entre coleção, pasta, ambiente e valores locais é documentada e coberta por testes.
- [ ] Referências ausentes e ciclos indicam campo e variável.
- [ ] A prévia mostra a origem e mascara valores sensíveis. O ambiente ativo fica identificável antes de enviar.

Depende de P0-01 e P0-04.

### P0-08 Implementar herança e inspeção de autenticação

Diferenciar autenticação herdada, sobrescrita e desativada explicitamente.

- [ ] Coleção, pasta e requisição suportam Basic, Bearer, API key, herdar e sem autenticação.
- [ ] O painel mostra a regra ativa e permite navegar até onde foi configurada.
- [ ] O motor aplica a regra com precedência testada para cabeçalhos e parâmetros explícitos.

Depende de P0-01 e P0-07.

### P0-09 Separar credenciais do workspace

Usar o cofre do sistema no Linux, com suporte a referências para execução local e CI.

- [ ] Segredos persistidos são referências e os valores não entram em exports, logs, históricos, cópias ou diffs por padrão.
- [ ] Migração de valores antigos permite revisão antes de gravar e explica como tratar backups antigos.
- [ ] Sessões com cofre indisponível exibem um estado acionável e podem usar credenciais temporárias.

Depende de P0-01 e P0-07.

### P0-10 Dar contexto a respostas 401 e 403

Mostrar a mensagem retornada, a autenticação efetiva, o ambiente ativo e desafios do servidor.

- [ ] 401 e 403 são respostas HTTP inspecionáveis e aparecem separados de DNS, timeout e falhas TLS.
- [ ] O painel abre com acesso direto ao corpo e exibe `WWW-Authenticate` quando presente.
- [ ] A interface não atribui uma causa sem evidência e não imprime valores de credenciais.

Depende de P0-02, P0-07 e P0-08.

### P0-11 Criar matriz de testes e referência de desempenho

Cobrir núcleo, transporte, migração e fluxos de desktop com ambientes reproduzíveis.

- [ ] CI executa formatação, Clippy e testes de regressão do aplicativo Rust, incluindo migração e rede em loopback. O protótipo Python serve como referência de compatibilidade durante a migração.
- [ ] Smoke tests guardam evidência de importação, salvamento, abertura, 401 e cancelamento.
- [ ] Benchmark registra hardware, distro, pacote, p50/p95 e RSS em três tamanhos de coleção.

Depende de P0-01 e P0-03.

### P0-12 Empacotar a primeira versão Linux

Entregar instalação local suportada para Ubuntu e documentar a atualização.

- [ ] Artefato versionado tem checksum, entrada de menu e instruções de instalar e remover.
- [ ] Teste em máquina limpa valida abrir, importar, enviar, atualizar e recuperar workspace.
- [ ] Processo de distribuição define licença, inventário de dependências e responsável por lançamentos.

Depende de P0-02, P0-04, P0-09 e P0-11.

### P1-01 Ampliar o importador do Postman

Migrar coleções e ambientes com relatório por item.

- [ ] Fixtures incluem pastas, auth herdada, `noauth`, variáveis, corpos comuns, exemplos e itens desativados.
- [ ] Scripts e tipos de autenticação ainda ignorados aparecem no relatório. Importar não executa scripts.
- [ ] Reimportação permite revisar duplicatas antes de aplicar.

Depende de P0-01 e P0-08.

### P1-02 Importar e exportar coleções Insomnia

Mapear recursos documentados com relatório de compatibilidade.

- [ ] Importação de pelo menos um formato exportado atual é exercitada por fixtures versionadas.
- [ ] Coleção, pastas, ambientes e auth básica mantêm suas relações.
- [ ] Exportação explicita perdas e exclui valores sensíveis por padrão.

Depende de P0-06, P0-08 e P0-09.

### P1-03 Colar cURL e copiar cURL seguro

Permitir importar uma linha cURL suportada sem executar um shell.

- [ ] Flags usuais de método, URL, cabeçalhos e dados têm testes com aspas e escapes.
- [ ] Flags não reconhecidas são listadas e o comando não executa subcomandos ou leitura automática de arquivos.
- [ ] A cópia mascara credenciais e é verificada com testes de round-trip.

Depende de P0-05 e P0-09.

### P1-04 Importar OpenAPI 3.0 e 3.1

Converter operações de JSON e YAML em coleções editáveis.

- [ ] Preservar método, caminho, parâmetros, exemplos e servidores quando presentes.
- [ ] Referências locais são resolvidas com limite e referências remotas são apontadas sem tráfego automático.
- [ ] O relatório distingue operações importadas, incompletas e ignoradas.

Depende de P0-01 e P0-06.

### P1-05 Enviar multipart e arquivos

Cobrir upload de formulário e de conteúdo binário.

- [ ] Campos repetidos, nomes de arquivo, MIME e arquivos vazios funcionam contra servidor local.
- [ ] Arquivos são consumidos com limite ou streaming e podem ser cancelados.
- [ ] Export não incorpora conteúdo do disco e a UI indica caminhos ausentes.

Depende de P0-02 e P0-05.

### P1-06 Adicionar OAuth 2

Cobrir os fluxos usualmente usados por aplicações desktop e integrações de serviço.

- [ ] Authorization Code com PKCE e Client Credentials são verificados com provedor de teste.
- [ ] Estado, expiração e renovação têm diagnóstico visível e tokens passam pelo cofre.
- [ ] Cancelamento e callbacks inválidos têm testes.

Depende de P0-08 e P0-09.

### P1-07 Gerenciar cookies, proxies e certificados

Dar controles explícitos para uso local e ambientes corporativos.

- [ ] Cookie jar tem isolamento por workspace e ações de visualizar, apagar e desativar.
- [ ] Proxy, CA adicional e mTLS têm configuração testada e erros identificáveis.
- [ ] Certificados e chaves referenciados localmente não entram em exportações de coleção.

Depende de P0-02 e P0-09.

### P1-08 Inspecionar a troca HTTP e a resposta

Adicionar busca, quebra de linha, JSON navegável e detalhes da conexão.

- [ ] Status, tamanho, cabeçalhos repetidos e tempos disponíveis estão acessíveis.
- [ ] Dados grandes ou binários têm visualização limitada e exportação do corpo inteiro aceito.
- [ ] Detalhes de requisição exibem versão efetiva com segredos removidos por padrão.

Depende de P0-02 e P0-10.

### P1-09 Criar histórico local com retenção

Permitir repetir uma requisição recente e revisar incidentes.

- [ ] Histórico é filtrável por coleção, método e status, com retenção ajustável e limpeza.
- [ ] Credenciais e conteúdos sensíveis ficam fora do histórico por padrão.
- [ ] Repetir abre um rascunho para revisão em vez de enviar automaticamente.

Depende de P0-06 e P0-09.

### P1-10 Melhorar navegação e atalhos

Dar acesso rápido a ações, requisições e ambientes.

- [ ] Busca por nome, método, pasta e URL encontra a requisição com o teclado.
- [ ] Atalhos exibidos na interface atendem envio, salvamento e troca de abas.
- [ ] Choques entre atalhos do editor e do app são cobertos por teste de interação.

Depende de P0-04 e P0-06.

### P1-11 Validar onboarding e distribuição com usuários

Observar desenvolvedores migrando coleções reais em uma versão candidata.

- [ ] De 3 a 5 participantes completam importação, troca de ambiente, envio e diagnóstico.
- [ ] Medir primeira resposta, pontos de desistência e pedidos de ajuda sem coletar credenciais.
- [ ] Achados viram issues priorizadas, com evidência anonimizada.

Depende de P0-12, P1-01 e P1-08.

### P2-01 Executar coleções manualmente com dados de teste

Rodar uma sequência escolhida de requisições sobre a mesma API usada pelo editor.

- [ ] Usuário revisa ordem, ambiente, valores e política de erro antes de iniciar.
- [ ] Cancelamento interrompe o próximo passo e o relatório registra resultados por iteração.
- [ ] Dados CSV e JSON são opcionais, locais e exercitados por fixtures.

Depende de P0-02 e P0-07.

### P2-02 Definir asserções e encadear respostas

Oferecer verificações declarativas antes de incluir um runtime de scripts.

- [ ] Validações cobrem status, cabeçalho, JSON e latência, com mensagens por asserção.
- [ ] Extração nomeada para etapas seguintes tem escopo por execução e é mascarada quando sensível.
- [ ] Valores ausentes ou respostas inválidas produzem falha compreensível.

Depende de P2-01.

### P2-03 Entregar CLI para desenvolvimento e CI

Usar modelos, transporte e runner compartilhados.

- [ ] Suporta listar, enviar requisição selecionada e executar coleção com ambiente explícito.
- [ ] Saídas e códigos de processo são documentados e relatórios JSON/JUnit são testados.
- [ ] Segredos podem entrar por ambiente do processo ou provedor configurado sem aparecer em logs.

Depende de P0-02, P0-09 e P2-02.

### P2-04 Definir coleções versionáveis e exportações estáveis

Experimentar um layout ordenado que produza diffs pequenos em repositórios.

- [ ] Exportar duas vezes sem alterações produz os mesmos arquivos e conteúdo.
- [ ] Import de volta preserva IDs, ordem e referências sem credenciais.
- [ ] Conflitos têm diagnóstico claro e o backup local continua recuperável.

Depende de P0-06, P0-09 e P1-01.

### P3-01 Avaliar scripts e compatibilidade de automação

Medir a demanda por scripts pré e pós-requisição, incluindo coleções importadas.

- [ ] Inventariar APIs necessárias, modelo de permissões e custo de manutenção.
- [ ] Avaliar isolamento de filesystem, processos, rede e credenciais antes de propor execução.
- [ ] Registrar decisão de escopo e exemplos que as asserções declarativas já cobrem.

Depende de P1-11 e P2-02.

### P3-02 Avaliar GraphQL, WebSocket, SSE e gRPC

Priorizar próximos protocolos e fluxos de streaming usando demandas de usuários.

- [ ] Estimar trabalho e dependências por protocolo, incluindo ferramentas de debug.
- [ ] Selecionar candidatos por frequência, impacto e capacidade de teste local.
- [ ] Documentar decisão e riscos de desempenho para cada candidato.

Depende de P1-11.

### P3-03 Avaliar outras plataformas e colaboração hospedada

Verificar se expansão para macOS, Windows ou recursos hospedados se justifica.

- [ ] Comparar instalação, cofre, suporte de interface e custo de manutenção por plataforma.
- [ ] Levantar demanda por sync, mocks e monitores e como ela convive com dados locais.
- [ ] Documentar decisão e pré-requisitos de privacidade e operação.

Depende de P1-11 e P2-04.

### P3-04 Avaliar testes de MCP e funções no myhttp

Avaliar, como diferencial do myhttp, um espaço local de testes para requisições HTTP, servidores Model Context Protocol (MCP) e chamadas de função com entradas JSON. Validar quais tarefas ficam mais fáceis quando os três fluxos compartilham ambientes, casos de teste e inspeção de resultados.

- [ ] Prototipar a conexão com um servidor MCP de teste, a descoberta de ferramentas e a chamada de uma ferramenta escolhida, mostrando argumentos, resposta, erros e duração.
- [ ] Prototipar casos de teste para funções com schema JSON, argumentos editáveis e resultados esperados. Definir quais adaptadores farão parte da primeira versão.
- [ ] Testar o fluxo com fixtures determinísticas e registrar como permissões, cancelamento, credenciais e dados sensíveis serão tratados.
- [ ] Validar com usuários se a experiência integrada justifica a implementação e definir o escopo do MVP.

Depende de P1-11.

Relacionado a P2-02 e P3-02.
