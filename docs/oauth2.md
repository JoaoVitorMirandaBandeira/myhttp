# OAuth 2 no núcleo

A crate `myhttp-oauth` obtém, guarda e renova tokens. Ela não tem interface: quem chama abre o navegador e persiste os metadados. Fluxos: Authorization Code com PKCE (`S256`) e Client Credentials, com renovação por `refresh_token`.

## Uso

1. `OAuthSession::new(config, id, resolver, transport, metadata, clock)`. O `id` nomeia os itens `<id>.access` e `<id>.refresh` do cofre.
2. Authorization Code: `begin_authorization(CallbackOptions)`, abrir `authorization_url()` e chamar `finish_authorization(pending, &cancel)`.
3. `access_token(&cancel)` devolve um token utilizável. Em Client Credentials, também obtém o primeiro. `renew(&cancel)` pede outro mesmo que o atual sirva.
4. `state()` dá o diagnóstico e `metadata()` a cópia a persistir. `TokenMetadata::state(agora)` faz o mesmo sem criar a sessão, e `settled()` espera um pedido já enviado antes de persistir.

`client_secret_basic` é o padrão e `client_secret_post`, opcional. Cliente público (sem segredo) só com PKCE.

## Retorno do navegador

O servidor escuta em `127.0.0.1`, em porta livre ou configurada (padrão: `/callback`, 5 minutos). No caminho esperado, `state` errado, `error` do provedor, código ausente ou parâmetro repetido encerram a espera com um `CallbackError` próprio. Outros caminhos (favicon), métodos e conexões mudas são recusados sem encerrar; o erro de tempo limite conta os caminhos desconhecidos. A porta é liberada em qualquer saída.

## Tokens e estado

- Os tokens ficam no cofre; os metadados guardam só referências. Sem cofre, valem apenas na sessão atual (`store_or_session`).
- O token é renovado 30 s antes de vencer. Chamadas simultâneas compartilham um pedido e seu resultado. Sem `expires_in`, não há renovação antecipada.
- Sem novo `refresh_token` na renovação, o anterior é mantido; numa nova autorização, é descartado.
- Estados: sem token, válido até, vencido, renovando, precisa autorizar e falhou. Enquanto o token atual serve, uma falha fica só em `metadata().last_failure`.
- `invalid_grant` na renovação exige nova autorização.
- Com o cofre fechado, Client Credentials pede outro token e o guarda na sessão; Authorization Code devolve o erro do cofre.

## Na janela Rust

A tela abre pelo botão "OAuth 2…" da aba Autorização. As configurações ficam em `desktop_oauth`, no arquivo do workspace, com as referências do cofre e os metadados; o segredo do cliente vai para `<id>.client`. A requisição usa o token como Bearer por `myhttp-secret://keyring/<id>.access`. Obter e renovar usam o cofre e a rede; esquecer tokens usa só o cofre. Trocar fluxo, endpoints ou client ID apaga os tokens.

- O envio não renova o token: use "Renovar".
- Não há exclusão de uma configuração.
- Fechar a janela durante um pedido pode deixar no cofre um token cujos metadados não foram gravados.
- Se o token for renovado com o cofre bloqueado e já havia um no cofre, ao abrir o cofre a requisição volta a usar o antigo até a próxima renovação.
- O que foi digitado e não salvo na tela se perde, sem aviso, ao trocar de configuração ou fechar a janela.

## Segurança

- Autorização e token exigem `https`, salvo em loopback. O endpoint de token `http` nunca passa pelo proxy.
- Redirecionamentos do endpoint de token não são seguidos, e a resposta é limitada a 64 KiB.
- `error` e `error_description` são cortados e têm os segredos conhecidos removidos. `Debug` e erros não mostram tokens, código ou segredo.

## Limites

- Não há logout nem revogação no provedor. `SecretResolver::delete` apaga o item local; uma referência descartada sem essa chamada deixa o valor no cofre até ser sobrescrito.
- Cancelar `access_token` encerra a espera, mas a renovação já iniciada segue até o fim (para não perder um `refresh_token` rotacionado). O acesso ao cofre não é cancelável.
- `state()` não consulta o cofre: uma referência de sessão perdida só aparece no próximo `access_token`.
- Quem chama deve manter um clone do `Arc<SecretResolver>` fora do contexto assíncrono, e o runtime Tokio vivo até a renovação em segundo plano terminar.
- Use uma `OAuthSession` (e seus clones) por `id`: duas sessões com o mesmo `id` renovam em paralelo.
- Se a renovação falhar nos 30 s finais, a chamada devolve o erro, mesmo com o token ainda válido.
