# Comparação e decisão do motor de transporte HTTP

Este documento registra a avaliação técnica da issue `#2` (`[P0-02]`) e a evolução de transporte da issue `#19` (`[P1-07]`) para o motor HTTP compartilhado em Rust (`crates/myhttp-transport`), usado tanto pela CLI (`myhttp-engine`) quanto pela integração da interface desktop.

## Comparação de alternativas

| Critério | `curl` via subprocesso (`myhttp/transport.py`) | `reqwest` | `hyper` + `hyper-util` + `hyper-rustls` + `rustls` (escolhido) |
| --- | --- | --- | --- |
| **HTTP/1.1 e HTTP/2** | Depende do binário `curl` instalado no sistema | Suportado | Suportado nativamente via ALPN (`h2`, `http/1.1`), inclusive dentro de túnel `CONNECT` |
| **Cabeçalhos repetidos e ordem** | Exige parsing textual frágil de `--dump-header` | `HeaderMap` preserva múltiplos valores, mas a API de redirecionamento é menos transparente | Controle direto de `http::HeaderMap` no envio e coleta ordenada na resposta |
| **Redirecionamentos** | Não segue por padrão; exige flags externas e expõe pouco controle por salto | Política configurável, porém menos visibilidade de cada salto sem hooks extras | Padrão `RedirectPolicy::None` (3xx direto como o `curl`) e `Follow` explícito com histórico por salto, reavaliação de exceções de proxy e remoção de `Authorization`/`Cookie` em cross-origin |
| **Limite de corpo em streaming** | `--max-filesize` só falha no código 63 ao final/limite do `curl` | Precisa ler stream manual com `bytes_stream()` | Leitura quadro a quadro (`BodyExt::frame`) com rejeição imediata por `Content-Length` ou acúmulo em voo |
| **Timeout e cancelamento** | Polling a cada 100 ms em `Popen.communicate()` + `kill()` | Cancelável via drop da future; timeout global | `CancelHandle` (`CancellationToken`) cooperativo em `tokio::select!` + timeout explícito de conexão (incluindo túnel `CONNECT`) e troca |
| **TLS, CAs e mTLS** | OpenSSL/GnuTLS do sistema | `rustls` ou `native-tls` | `rustls` (`ring`) + `rustls-native-certs`, verificação estrita habilitada por padrão, CAs adicionais em DER e identidade mTLS de cliente (`TlsOptions` / `ClientIdentity`) |
| **Categorização de erros** | Mensagem livre do `stderr` do `curl` | `reqwest::Error` agrupa parte das causas sem granularidade uniforme de TLS/DNS/proxy | `ErrorKind` estruturado (`invalid_request`, `dns`, `connect`, `proxy`, `tls`, `timeout`, `cancelled`, `redirect_limit`, `body_too_large`, `protocol`) sem vazar credenciais |
| **Thread da interface** | Thread Python bloqueada esperando subprocesso | Requer runtime Tokio próprio | `HttpRuntime` encapsula Tokio multi-thread e expõe `spawn_send` não bloqueante (`InFlightRequest`) e `send_blocking` |
| **Evolução para `#19` (cookies, proxy, mTLS)** | Flags de CLI acopladas ao `curl` | Cookies/proxy embutidos, mTLS mais rígido na configuração por requisição | Proxy HTTP explícito, CAs adicionais, mTLS e cookie jar isolado por workspace entregues no transporte |

## Decisão

Adotar **`hyper` 1 + `hyper-util` + `hyper-rustls` + `rustls` (`ring`) + `rustls-native-certs`** no crate dedicado `myhttp-transport`.

Motivações principais:
1. **Controle explícito sobre o protocolo e segurança**: garante paridade com o comportamento atual do protótipo Python (`RedirectPolicy::None` por padrão, timeout de conexão de 10 s, timeout total de 30 s, limite de corpo de 16 MiB e prévia de 512 KiB) sem depender de subprocessos nem de `curl` instalado.
2. **Separação clara entre núcleo e rede**: `myhttp-core` permanece puro (modelos, variáveis, preparação e migração) e `myhttp-transport` recebe apenas `PreparedRequest`.
3. **Pronto para UI e CLI**: `HttpRuntime::spawn_send` retorna imediatamente sem travar a thread de interface e permite cancelamento cooperativo imediato via `CancelHandle`; a CLI usa `HttpRuntime::send_blocking` no subcomando `myhttp-engine send`.
4. **Dependências reproduzíveis no Linux**: uso do provedor criptográfico `ring` no `rustls` evita dependência de toolchain C++ (`cmake`/`aws-lc-rs`) em builds de distribuição Ubuntu.

## Proxy HTTP explícito, CA adicional e mTLS (`#19`)

### O que existe no transporte
- **Proxy HTTP explícito (`TransportOptions::proxy`)**:
  - Padrão desativado (`None`); variáveis de ambiente (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`) **não** são lidas.
  - Endereço no formato `http://host:porta` (`ProxyOptions`), sem credenciais embutidas na URL.
  - Destinos `http` usam requisição em forma absoluta (`absolute-form`) através do proxy; destinos `https` abrem túnel `CONNECT` e negociam TLS ponta a ponta com o servidor de destino (preservando HTTP/2 via ALPN `h2`, timeout, cancelamento, limite de corpo e redirecionamentos).
  - Autenticação Basic opcional (`ProxyAuth`): o cabeçalho `Proxy-Authorization` é marcado como sensível (`set_sensitive(true)`) e enviado exclusivamente ao proxy — nunca ao servidor de destino, nunca dentro do túnel `CONNECT` e nunca após redirecionamento para destino na lista de exceções. Um `Proxy-Authorization` informado nos cabeçalhos da requisição é sempre descartado, com ou sem proxy: a credencial vem apenas de `ProxyOptions::auth`.
  - Lista explícita de exceções (`ProxyOptions::no_proxy`): suporta host exato (`api.interno`), sufixo de domínio para subdomínios (`.interno` ou `*.interno`, que não incluem o próprio `interno`) e endereço IP literal (`127.0.0.1`, `::1`, `[::1]`), reavaliados a cada salto de redirecionamento. Entradas que nunca casariam (com porta, esquema, caminho ou curinga solto) são recusadas na criação do cliente.
  - O conector é próprio porque o `Tunnel` do `hyper-util` não informa o status de um `CONNECT` recusado.
- **CA adicional e mTLS (`TlsOptions`)**:
  - Raízes do sistema (`use_native_roots`) combináveis com CAs adicionais em DER (`additional_root_certs`), mantendo verificação TLS sempre ativa.
  - Autenticação mTLS opcional via `ClientIdentity`: cadeia de certificados do cliente em DER (certificado folha primeiro) e chave privada em DER (PKCS#8, PKCS#1 ou SEC1). Cadeia vazia, DER inválido ou chave privada incompatível com o certificado falham imediatamente em `TransportClient::new` com `ErrorKind::Tls` e mensagem clara.
  - Com `ClientIdentity`, `RedirectPolicy::Follow` não segue redirecionamento para outra origem (esquema, host ou porta): devolve a própria resposta 3xx, como em `RedirectPolicy::None`.
- **Erros identificáveis e proteção de segredos**:
  - `ErrorKind::Proxy` (`proxy`) cobre proxy inacessível, falha de comunicação com o proxy, autenticação recusada (`407`, inclusive em requisições `http` via proxy, diferenciando-a de uma resposta `HttpResponse` do destino) e `CONNECT` recusado com o código de status HTTP retornado pelo proxy.
  - Falha de verificação TLS do destino através do túnel `CONNECT` e exigência ou rejeição de certificado de cliente mTLS pelo destino permanecem classificadas como `ErrorKind::Tls`. No TLS 1.3 o servidor só recusa o certificado depois de o cliente concluir o handshake; o transporte lê o alerta pendente mesmo quando a escrita falha primeiro.
  - Tempo esgotado ao conectar ao proxy ou ao abrir o túnel é `ErrorKind::Timeout`, como na conexão direta.
  - `Debug` de `TransportOptions`, `TlsOptions`, `ClientIdentity`, `ProxyOptions` e `ProxyAuth` redige chave privada e credenciais (`[REDACTED]`), e mensagens de erro não incluem segredos.

### Limites atuais
- Apenas proxy HTTP explícito (`http://host:porta`) com autenticação Basic opcional é suportado; proxies HTTPS, SOCKS4/SOCKS5, PAC/WPAD, descoberta automática do sistema/variáveis de ambiente e esquemas como Digest/NTLM/Kerberos no proxy ficam fora.
- Certificados adicionais, cadeia mTLS e chave privada devem ser fornecidos já decodificados em DER (conversão de PEM/PKCS#12, desbloqueio de chaves protegidas por senha, persistência local, flags de CLI e controles de interface pertencem às demais camadas).
- As exceções `no_proxy` avaliam host exato, sufixo de domínio e IP exato (sem blocos CIDR, portas por regra ou curinga global).
- Em `http` via proxy, todo `407` é atribuído ao proxy, mesmo que ele apenas repasse um `407` do destino; outras respostas geradas pelo proxy (por exemplo, `502`) chegam como `HttpResponse`, pois o protocolo não permite distingui-las.

## Cookie jar por workspace (`#19`)

### O que existe no transporte
- **Desativado por padrão**: sem `TransportOptions::cookie_jar`, nenhum cookie é guardado nem acrescentado.
- **Isolamento**: `CookieJar` pertence a quem o criou e não há estado global; cada workspace cria o seu. Clonar compartilha o mesmo conteúdo, inclusive entre clientes.
- **Regras**: domínio, caminho, expiração e interpretação de `Set-Cookie` vêm do crate `cookie_store`. Além delas, `Secure` só é enviado por `https`, mesmo em loopback.
- **Sufixos públicos**: o `cookie_store` recusa `Domain=com.br` somente quando recebe a lista de sufixos, e não traz nenhuma embutida.
  - `CookieJar::with_public_suffix_list(texto)` recebe o conteúdo de `public_suffix_list.dat` e aceita cookies para domínios superiores, menos os sufixos da lista.
  - `CookieJar::new()` (sem lista) falha fechado: `Domain` igual ao host vira cookie só daquele host, e qualquer outro `Domain` é recusado. Cookies não são compartilhados com subdomínios.
- **Envio e recepção**: valem em cada salto de redirecionamento. O `Set-Cookie` das respostas é guardado, inclusive o de respostas 3xx (seguidas ou não), e os cookies do destino são acrescentados. Uma resposta `407` do proxy HTTP não é guardada.
- **`Host` manual**: se o host dele difere do host da URL do salto (sem diferenciar maiúsculas e ignorando a porta) ou é inválido, o jar não envia nem guarda cookies nesse salto.
- **Precedência**: um `Cookie` escrito na requisição vence os cookies de mesmo nome do jar, e tudo é enviado num único cabeçalho `Cookie`, marcado como sensível. Sem jar, ou com ele desativado, os cabeçalhos manuais seguem como foram escritos. A remoção do `Cookie` manual ao mudar de origem continua.
- **Ações**: `list` (domínio, caminho, nome, expiração, se é só do host, `Secure`, `HttpOnly`), `remove`, `clear` e `set_enabled`. Desativado, o jar não envia nem guarda, mas mantém o conteúdo. O valor só sai pelo método `value`; `Debug` do jar e a listagem não o contêm.
- **Persistência**: `to_json` e `load_json`. Cookies de sessão e expirados são descartados; a leitura substitui o conteúdo e reaplica as regras do jar de destino (sem lista, cookies de domínio são descartados). O estado ativado/desativado e a lista de sufixos não são serializados.

### Limites atuais
- O JSON contém os valores em texto claro. Quem gravar deve tratá-lo como segredo, com permissão restrita, e **nunca** dentro do workspace, para não entrar em exportações.
- Cookies são isolados por jar, domínio e caminho, não por porta nem por esquema (salvo `Secure`).
- Uma resposta `http` consegue criar ou sobrescrever cookies `Secure`, e os prefixos `__Host-`/`__Secure-` e o atributo `SameSite` não são aplicados.
- Não há limite de quantidade nem de tamanho de cookies no jar.
- `HttpResponse` preserva os cabeçalhos recebidos, então seu `Debug` ainda mostra os valores de `Set-Cookie`, com ou sem jar.

## Tela "Rede" da janela Rust (`#19`)

- Proxy, exceções, CA adicional, certificado e chave do cliente (só os caminhos, em PEM ou DER) e os cookies valem para os envios. A configuração é validada ao salvar; os certificados são relidos a cada envio.
- Há um arquivo por workspace em `$XDG_DATA_HOME/myhttp/rede/`, identificado pelo caminho do workspace, com permissão `0600` e gravação atômica. Nada disso entra no workspace nem em exportações. Se o arquivo não puder ser lido, o envio e a gravação ficam bloqueados.
- URL de proxy com `@` é recusada: a senha não é gravada.
- Cookies podem ser listados (sem o valor inteiro), apagados e desativados, com efeito imediato.

Limites: não há proxy com autenticação nem chave protegida por senha; cookies de sessão somem ao fechar e, sem lista de sufixos, não são compartilhados com subdomínios; mover o workspace deixa as preferências para trás; com duas janelas no mesmo workspace, a última gravação vence; o formulário não salvo se perde ao fechar a janela, como o de ambientes.

## Respostas `text/event-stream` em partes (`#183`)

### O que existe no transporte
- **API**: `TransportClient::send_events` e `send_upload_events` (e `HttpRuntime::spawn_events`, que devolve `InFlightDelivery`) recebem um callback `FnMut(SseEvent) + Send`. `send` e `send_upload` não mudaram.
- **Quando entrega em partes**: só com status 2xx e media type `text/event-stream` (com ou sem parâmetros, sem diferenciar maiúsculas), e método diferente de `HEAD`. Qualquer outra resposta volta como `Delivery::Complete`, igual a `send`, inclusive um `404` com `text/event-stream`.
- **Tempo limite**: o total (30 s por padrão) vale até os cabeçalhos, com os redirecionamentos. Depois disso, o corpo do stream não tem limite de tempo; quem decide o fim é o servidor, ou o cancelamento. O de conexão continua valendo. Na resposta comum, o total continua cobrindo o corpo.
- **Tamanho**: `max_body_bytes` não vale para o stream. Quem usa o callback decide quanto guardar.
- **Fim**: `EventStream::finished()` devolve sempre um `StreamEnd`: `received_bytes` (bytes do corpo lidos da rede), `total` (desde o início do envio no transporte até o fim) e `error` (`None` no fim normal; motivo da queda ou `Cancelled`). Os eventos já entregues valem nos dois casos, e `rest` traz o texto do bloco que não chegou a uma linha em branco.
- **Cancelamento**: `CancelHandle::cancel` encerra a leitura logo, mesmo com o servidor em silêncio (o teste de integração exige menos de 500 ms).
- **Arquivo**: o envio com `UploadBody` segura os arquivos enquanto o corpo do stream é lido.

### O leitor de eventos (`src/sse.rs`)
- Função pura `SseParser::push(bytes) -> Vec<SseEvent>`, que aceita pedaços de qualquer tamanho. Cobre `\n`, `\r\n` e `\r` (um `\r` no fim do pedaço já fecha a linha, e o `\n` seguinte é ignorado), BOM no começo do fluxo, linhas de comentário, `event`, `id` (persistente entre eventos, sem NUL), `retry` (ignorado: não há reconexão) e campos sem `:`.
- Um bloco só vira evento se tiver algum `data`, como manda a especificação. Um bloco sem linha em branco no fim do fluxo não vira evento: `finish()` o devolve como texto (`rest`), e ele entra só no texto de Copiar e Salvar.
- Cada evento guarda o texto bruto que chegou (`raw`): as linhas, com `\n` no lugar de `\r\n` e `\r`, o BOM removido e a linha em branco final. Comentários e campos desconhecidos continuam no bruto.
- Limites: `MAX_EVENT_BYTES` (256 KiB) para os dados e para o texto bruto de um evento, e `MAX_LINE_BYTES` (256 KiB + 1 KiB) por linha, para que um JSON de uma linha só caiba. O que passa disso é cortado no limite de caractere UTF-8, e o evento sai com `truncated = true`. Um bloco só de comentários não cresce além do limite do bruto.

### Na janela
- A resposta fica em `ResponseState::Sending` com `LiveStream` enquanto chega, e mostra **Recebendo** com a contagem e a lista. Depois do fim, vira `Complete`, com o mesmo modo de lista.
- O registro (`prototypes/desktop/src/event_log.rs`) guarda até 1.000 eventos ou 1 MiB, contando o texto bruto, os dados, o tipo e o id de cada um (um id grande que se repete conta em cada evento). O que sai conta em `dropped` e em bytes, e a tela avisa. A lista desenha os últimos 200 eventos guardados, também com aviso.
- O redesenho roda a cada 150 ms e só quando chegou evento. A tela guarda uma foto da lista. Com a rolagem no fim (com 24 px de folga), a foto acompanha os eventos novos; ao subir, só a lista para, e a tela mostra "N evento(s) novo(s) abaixo" com o botão **Ir para o fim**. Os números (recebidos, guardados, descartados, cortados) seguem o registro mesmo com a lista parada, então o aviso de descarte aparece na hora. Mudar a altura da área (por exemplo, ao abrir um evento) não tira o acompanhamento. Ao terminar, a foto é trocada uma última vez pelo registro completo.
- Ao abrir um evento, os dados aparecem formatados se forem JSON válido. O corte é de 16 KiB.
- **Cancelar** encerra a conexão e mantém o que chegou, com o motivo. A resposta fica como `Complete`, com o corpo parcial.
- **Copiar corpo** e **Salvar corpo…** usam o texto recebido: o bruto de cada evento guardado, na ordem, mais o bloco final sem fim, se houver. Eventos que saíram da memória não entram, e a tela avisa. Eventos cortados ao chegar também são avisados, porque o texto sai cortado. O aviso do último salvamento aparece também no stream.
- O **script de depois** roda só num fim normal. `res.text` é o texto recebido (o mesmo de Copiar), e o script ganha uma nota se houve descarte. Cancelado ou com queda, o script não roda, como não roda quando o corpo de uma resposta comum falha.
- O histórico registra um envio só, ao terminar: `Outcome::Response` com o status e `size` igual a `received_bytes` (bytes da rede), e a duração igual a `total`. Vale também quando a resposta caiu ou foi cancelada depois dos cabeçalhos. Antes dos cabeçalhos, vale o desfecho de falha, como sempre. O tempo do script de antes não entra na duração.

### Limites atuais
- Reconexão automática, `Last-Event-ID` em nova conexão, WebSocket e gRPC ficam fora.
- A lista da tela mostra no máximo 200 eventos de uma vez; os demais guardados aparecem só no texto copiado ou salvo.
- Enquanto o stream chega, não há abas **Cabeçalhos** e **Detalhes**; depois do fim, elas aparecem com os dados da resposta, como em qualquer outra.

## Envio de arquivo e multipart (`#17`)

### O que existe no transporte
- **API**: `TransportClient::send_upload` recebe a requisição preparada (com `body` igual a `None`) e um `UploadBody`; `HttpRuntime::spawn_send_upload` e `send_upload_blocking` são os equivalentes. `send` não mudou.
- **Origens**: `UploadBody::File` envia o conteúdo de um arquivo, com o `Content-Type` dos cabeçalhos da requisição (nenhum é acrescentado). `UploadBody::Multipart` envia campos de texto e de arquivo na ordem dada, com nomes repetidos.
- **Multipart**: o nome do arquivo é o informado ou o do caminho, e o MIME é o informado ou `application/octet-stream`. MIME que não siga `tipo/subtipo[; nome=valor]` é recusado. Aspas, CR e LF em nomes viram `%22`, `%0D` e `%0A`. O delimitador tem 128 bits aleatórios e é gerado de novo se aparecer em um texto do formulário. O `Content-Type` gerado substitui o manual.
- **Arquivos**: abertos e medidos antes da conexão e lidos em blocos de 64 KiB. `Content-Length` e `Transfer-Encoding` manuais são substituídos pelo tamanho medido.
- **Erros de arquivo**: `TransportError::file_error()` devolve o caminho e o motivo (`NotFound`, `PermissionDenied`, `NotRegularFile`, `SizeChanged`, `Unreadable`), com `ErrorKind::InvalidRequest`. Só arquivos regulares são aceitos (ligações simbólicas são seguidas). Se o arquivo encolher ou crescer durante o envio, a requisição falha com `SizeChanged`.
- **Cancelamento e tempo limite**: os arquivos são fechados ao fim de cada salto, inclusive quando o servidor parou de ler. O tempo limite total (30 s por padrão) inclui o envio.
- **Redirecionamentos**: quando o corpo é preservado (`307`, `308` e `301`/`302` de métodos que não são `POST`), os arquivos são reabertos e medidos de novo só na mesma origem; para outra, a resposta 3xx é devolvida sem seguir. Quando vira `GET`, o corpo é descartado e as regras entre origens são as mesmas de `send`.
- **Resposta antecipada**: se a resposta chegar inteira antes do fim do envio, o restante é abandonado.

### Limites atuais
- Alteração de conteúdo que mantenha o tamanho não é detectada.
- Todos os arquivos de um formulário ficam abertos ao mesmo tempo, sujeitos ao limite de descritores do processo.
- A conexão com um servidor que parou de ler pode permanecer aberta, com o que já estava em buffer, até ele voltar a ler ou fechar. No HTTP/2 ela pode continuar no pool, e um novo envio ao mesmo host pode esperar pela janela dela até o tempo limite (não verificado).
- Um servidor HTTP/1.1 que responde (por exemplo, `413`) e fecha a conexão sem ler o resto pode produzir erro de conexão no lugar da resposta (não verificado).
- Não há compressão, retomada, progresso de envio, `Expect: 100-continue` nem formato de workspace, exportação, CLI ou interface para estes corpos.

## Cobertura de verificação

A suíte de integração em `crates/myhttp-transport/tests/transport.rs` e `crates/myhttp-engine/tests/check.rs` valida contra servidores locais em loopback (`127.0.0.1`):
- HTTP/1.1 (`POST`, query, corpo JSON, prévia binária e truncamento seguro de UTF-8);
- HTTP/2 sobre TLS (ALPN `h2`) com CA de teste, validação de DER/raízes vazias e rejeição padrão (`ErrorKind::Tls`) para certificado não confiável;
- Proxy HTTP em loopback para destinos `http` (forma absoluta) e `https` (túnel `CONNECT` com HTTP/2 por ALPN), autenticação Basic aceita e recusada (`407` -> `ErrorKind::Proxy`), `CONNECT` recusado com status, proxy inacessível e cancelamento durante o `CONNECT`;
- Ausência de vazamento de `Proxy-Authorization` ao servidor de destino, dentro do túnel TLS ou após redirecionamento para destino em `no_proxy`, além de exceções por host exato, sufixo de domínio e IP;
- mTLS em HTTP/1.1 e HTTP/2, direto e via proxy: certificado aceito, ausente ou de outra CA (`ErrorKind::Tls`), e falha imediata na criação do cliente com chave privada inválida ou trocada;
- Redação de chave privada e credencial do proxy em `Debug` das opções e marcação sensível do cabeçalho `Proxy-Authorization`;
- Cabeçalhos repetidos na requisição e na resposta (`Set-Cookie`, `WWW-Authenticate`);
- Cookie jar: isolamento entre jars e padrão sem jar, caminho, domínio alheio, sufixo público com e sem lista, expiração, `Secure` em `http`, redirecionamentos, precedência do `Cookie` manual, desativar/reativar, apagar, ida e volta em JSON e `Debug` sem valores (domínios fictícios passam por um proxy em loopback);
- Redirecionamentos desativados por padrão, seguimento com registro de saltos, conversão `POST` → `GET` em `303`, remoção de `Authorization` em cross-origin e detecção de loop (`ErrorKind::RedirectLimit`);
- Timeout (`ErrorKind::Timeout`), cancelamento prévio e em voo (`ErrorKind::Cancelled`) sem bloquear a thread chamadora;
- Limite de corpo por `Content-Length` e por streaming chunked (`ErrorKind::BodyTooLarge`), além de `HEAD` sem corpo;
- Envio de arquivo e multipart (`tests/transport/upload.rs`): bytes exatos, campos repetidos, nomes com acento, aspas e quebra de linha, MIME, arquivo vazio e maior que o bloco, HTTP/1.1, HTTP/2, proxy em forma absoluta e `CONNECT`, reabertura em `307`/`308`, arquivo inutilizável antes de conectar, mudança de tamanho, cancelamento, tempo limite e resposta antecipada;
- Stream `text/event-stream` (`tests/transport/sse.rs`): eventos entregues um a um, com o stream passando de um limite total reduzido para 300 ms (o padrão é 30 s) sem cair; timeout nos cabeçalhos e no envio comum; `send` comum seguindo o corpo inteiro; status de erro com `text/event-stream` como resposta comum; cancelamento com servidor em silêncio mantendo o que chegou (menos de 500 ms); queda no meio com o motivo; bloco final sem linha em branco como `rest`; e envio com arquivo entregando eventos da resposta. O leitor puro (linhas de 100 KiB sem corte, limites, BOM, CR/LF divididos) é coberto pelos testes de `src/sse.rs`. Na janela, `live_http` abre um stream num servidor local e `event_log`, `response_stream` cobrem registro, descarte, rolagem e contagem pendente;
- Respostas `401`/`403` preservadas como `HttpResponse` inspecionável separadas de falhas `Connect`, `Dns` e `Proxy`;
- Execução ponta a ponta do comando `myhttp-engine send --json` sem expor segredos no `stdout`/`stderr`.
