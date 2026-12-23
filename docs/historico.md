# Histórico local

O crate `myhttp-history` guarda um arquivo JSON por workspace, separado dele, no caminho informado por quem chama. O arquivo tem permissão `0600`, é gravado de forma atômica sob bloqueio e, se estiver corrompido ou em outra versão, gera erro e não é alterado.

**Entrada:** momento do envio, coleção, requisição, ambiente (ID e nome), método, URL enviada, status ou categoria do erro, duração, tamanho e versão HTTP. Filtros por coleção, método, status e erro se combinam. A retenção (padrão: 500 entradas e 30 dias) fica no arquivo e vale a cada gravação, inclusive nas limpezas; sem gravações, entradas vencidas continuam listadas. A idade conta do momento do registro. A limpeza é total, por coleção ou por entrada.

**Para repetir:** `Entry::draft()` devolve a requisição do workspace, limpa e sem ID, para revisão. Aplicá-la como rascunho cria outra requisição e preserva a original. Nada é enviado. Quem repete pode comparar `environment_id` com o ambiente ativo e avisar se mudou; o histórico não emite o aviso. `None` indica envio sem ambiente ou entrada anterior ao campo.

**O que fica de fora:** corpos de requisição (`body_omitted` avisa), campos desconhecidos e credenciais literais reconhecidas pelas regras de `myhttp-secrets` (`redacted` avisa). `{{variáveis}}` e referências `myhttp-secret://` são mantidas. As respostas só entram com a opção abaixo.

**Respostas (opcional):** desligada por padrão, no campo `keep_responses` do arquivo. Ligada, cada envio com resposta guarda status, cabeçalhos (com a máscara de `Set-Cookie`, `Authorization` etc.) e o corpo como recebido, já descomprimido. O corpo fica em `<arquivo>.respostas/<id>.json`, fora do arquivo principal, porque o arquivo principal é regravado inteiro a cada envio. A pasta tem permissão `0700`, cada arquivo `0600`.

- **Limites:** 512 KiB por resposta e 50 MiB no total. Acima do primeiro, o corpo não é guardado e o item diz o motivo (`TooLarge`). Binário, ou com caracteres de controle, também não é guardado (`Binary`). Passando do total, saem os corpos mais antigos e as entradas ficam (`Evicted`). Resposta em stream de eventos (`text/event-stream`) entra no histórico sem o corpo.
- **Estado na entrada:** o campo `body` diz `saved`, `too_large`, `binary`, `evicted` ou `failed` (falha ao gravar, em que o envio é registrado sem o corpo). Ausente quando não houve resposta, a opção estava desligada ou a entrada é de antes do campo.
- **Varredura:** toda gravação, feita sob o `.lock` do arquivo, apaga na pasta o que nenhuma entrada guardada referencia: corpos de entradas apagadas (**Apagar tudo**, **×**, coleção, retenção), temporários e sobras de queda no meio de uma gravação. Por isso não sobra corpo órfão.
- **Desligar** não apaga o que já foi guardado. Para apagar, use **Apagar tudo** ou **×**.
- **Aviso:** o corpo pode conter dados sensíveis e fica em texto claro neste computador. A tela diz isso ao lado da opção.
- **Leitura:** `History::saved_response(id)` devolve a resposta guardada. Sem gravação, nada é reescrito. Um arquivo de versão anterior abre com a opção desligada.

Um nome de parâmetro (em `params` ou na URL) escrito com variável é resolvido como no envio; se o resultado for sensível, o valor literal é limpo. Se não der para resolver, também é limpo. Nome de cabeçalho vindo de variável não é resolvido.

Se a URL enviada ainda revelar um valor de autenticação ou de variável de nome sensível (requisição, ambiente, pastas ou coleção), a entrada guarda a URL do workspace.

**Limites:** as regras reconhecem credenciais pelo nome. Um literal sob nome neutro (cabeçalho, parâmetro, caminho ou nome de requisição), ou o valor de uma variável de nome neutro, só é protegido se estiver no `Redactor` recebido, que deve conter os segredos resolvidos.
