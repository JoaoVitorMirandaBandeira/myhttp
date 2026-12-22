# Histórico local

O crate `myhttp-history` guarda um arquivo JSON por workspace, separado dele, no caminho informado por quem chama. O arquivo tem permissão `0600`, é gravado de forma atômica sob bloqueio e, se estiver corrompido ou em outra versão, gera erro e não é alterado.

**Entrada:** momento do envio, coleção, requisição, ambiente (ID e nome), método, URL enviada, status ou categoria do erro, duração, tamanho e versão HTTP. Filtros por coleção, método, status e erro se combinam. A retenção (padrão: 500 entradas e 30 dias) fica no arquivo e vale a cada gravação, inclusive nas limpezas; sem gravações, entradas vencidas continuam listadas. A idade vai do envio até o momento da gravação (no registro, o `now` de `record`, que pode ser posterior ao `sent_at`). A limpeza é total, por coleção ou por entrada.

**Para repetir:** `Entry::draft()` devolve a requisição do workspace, limpa e sem ID, para revisão. Aplicá-la como rascunho cria outra requisição e preserva a original. Nada é enviado. Quem repete pode comparar `environment_id` com o ambiente ativo e avisar se mudou; o histórico não emite o aviso. `None` indica envio sem ambiente ou entrada anterior ao campo.

**O que fica de fora:** corpos (`body_omitted` avisa), respostas, campos desconhecidos e credenciais literais reconhecidas pelas regras de `myhttp-secrets` (`redacted` avisa). `{{variáveis}}` e referências `myhttp-secret://` são mantidas.

Um nome de parâmetro (em `params` ou na URL) escrito com variável é resolvido como no envio; se o resultado for sensível, o valor literal é limpo. Se não der para resolver, também é limpo. Nome de cabeçalho vindo de variável não é resolvido.

Se a URL enviada ainda revelar um valor de autenticação ou de variável de nome sensível (requisição, ambiente, pastas ou coleção), a entrada guarda a URL do workspace.

**Limites:** as regras reconhecem credenciais pelo nome. Um literal sob nome neutro (cabeçalho, parâmetro, caminho ou nome de requisição), ou o valor de uma variável de nome neutro, só é protegido se estiver no `Redactor` recebido, que deve conter os segredos resolvidos.
