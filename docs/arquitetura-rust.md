# Arquitetura Rust

O executável `myhttp-engine` valida workspaces v1 e v2 e prepara requisições salvas sem abrir a janela, enviar tráfego ou imprimir credenciais. A preparação inclui escopo de variáveis, autenticação, URL, cabeçalhos e payload. O comando `migrate` cria um backup v1 antes de publicar o arquivo v2 por substituição atômica. Nesta etapa, os formatos compartilham o mesmo modelo de dados.

A interface Rust é uma entrega separada. GPUI via gpui-kit é a referência do mygui e o primeiro candidato para um protótipo com editor, atalhos, bordas divisíveis, acessibilidade e temas. O protótipo deve medir tamanho do binário, tempo de abertura, memória, distribuição e integração com Linux. A avaliação inclui GTK via gtk-rs se a experiência medida em GPUI impedir os requisitos de acessibilidade ou distribuição.

O núcleo trata dados serializáveis, regras de preparação e migração. O transporte lida com rede, cancelamento, limites e respostas. A UI cuida de rascunhos, navegação, estado de execução e renderização. A CLI e a UI devem chamar o mesmo núcleo e transporte quando o motor assumir o envio. A migração usa o arquivo de bloqueio `workspace.json.lock`. Operações futuras de gravação em Rust devem adquirir o mesmo bloqueio antes de modificar o workspace.

O novo transporte precisa ser comparado com o curl em HTTP/1.1 e HTTP/2, proxies, certificados do sistema, autenticação, streaming limitado e paridade dos cabeçalhos. A seleção da biblioteca de rede faz parte desse experimento.

A troca do fluxo padrão exige testes de importação e equivalência, execução em servidores controlados, um fluxo de migração ensaiado e pacote de desktop validado.
