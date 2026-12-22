# Histórico local

O crate `myhttp-history` guarda um arquivo JSON por workspace, separado dele, no caminho informado por quem chama. O arquivo tem permissão `0600`, é gravado de forma atômica sob bloqueio e, se estiver corrompido ou em outra versão, gera erro e não é alterado.

**Entrada:** momento, coleção, requisição, método, URL enviada, status ou categoria do erro, duração, tamanho e versão HTTP. Filtros por coleção, método, status e erro se combinam. A retenção (padrão: 500 entradas e 30 dias) fica no arquivo e vale a cada gravação, inclusive nas limpezas; sem gravações, entradas vencidas continuam listadas. A limpeza é total, por coleção ou por entrada.

**Para repetir:** `Entry::draft()` devolve a requisição do workspace, limpa e sem ID, para revisão. Aplicá-la como rascunho cria outra requisição e preserva a original. Nada é enviado.

**O que fica de fora:** corpos (`body_omitted` avisa), respostas, campos desconhecidos e credenciais literais reconhecidas pelas regras de `myhttp-secrets` (`redacted` avisa). `{{variáveis}}` e referências `myhttp-secret://` são mantidas.

Se a URL enviada ainda revelar um valor de autenticação ou de variável de nome sensível (requisição, ambiente, pastas ou coleção), a entrada guarda a URL do workspace.

**Limites:** as regras reconhecem credenciais pelo nome. Um literal sob nome neutro (cabeçalho, parâmetro, caminho ou nome de requisição), ou o valor de uma variável de nome neutro, só é protegido se estiver no `Redactor` recebido, que deve conter os segredos resolvidos.
