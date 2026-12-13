# Arquitetura Rust

A primeira etapa em Rust reusa o formato do protótipo para provar a migração com fixtures. O executável `myhttp-engine` valida um workspace versão 1 e prepara requisições salvas sem abrir a janela, enviar tráfego ou imprimir credenciais. A preparação inclui escopo de variáveis, autenticação, URL, cabeçalhos e payload. A janela GTK e o envio atual continuam disponíveis por `./run`.

A interface Rust é uma entrega separada. GPUI via gpui-kit é a referência do mygui e o primeiro candidato para um protótipo com editor, atalhos, bordas divisíveis, acessibilidade e temas. O protótipo deve medir tamanho do binário, tempo de abertura, memória, distribuição e integração com Linux. A avaliação inclui GTK via gtk-rs se a experiência medida em GPUI impedir os requisitos de acessibilidade ou distribuição.

O núcleo trata dados serializáveis e regras de preparação. O transporte lida com rede, cancelamento, limites e respostas. A UI cuida de rascunhos, navegação, estado de execução e renderização. A CLI e a UI devem chamar o mesmo núcleo e transporte quando o motor assumir o envio. O workspace Rust deve incluir leitura do formato v1, migração atômica com backup e testes de reversão antes de assumir a gravação.

O novo transporte precisa ser comparado com o curl em HTTP/1.1 e HTTP/2, proxies, certificados do sistema, autenticação, streaming limitado e paridade dos cabeçalhos. A seleção da biblioteca de rede faz parte desse experimento.

A troca do fluxo padrão exige testes de importação e equivalência, execução em servidores controlados, um fluxo de migração ensaiado e pacote de desktop validado.
