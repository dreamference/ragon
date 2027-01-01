## Ragon 0.9.12

**O Ragon 0.9.12 atualiza o isolamento do navegador nos nós e os relatórios para o telefone das tarefas agendadas.**

### O que recebe

- **Quando termina a sessão na página web, a sessão fica terminada.** Na 0.9.11, uma renovação da sessão que ainda estava a caminho podia trazê-la de volta. Os outros limites da renovação da sessão da 0.9.11 também foram corrigidos: uma cópia antiga do token de renovação de um navegador deixa de funcionar cerca de 30 segundos depois de ser substituída, e uma renovação que responde por outra conta termina a sessão. Uma falha breve do serviço de contas enquanto a página renova a sua sessão não a termina.

### Antes e depois de atualizar

- **Uma máquina Linux que adicionou com `ragon-admin node add` agora só responde ao seu nó principal e a si própria.** Antes, ainda respondia a todos na sua rede. A sua própria página web, a aplicação de ambiente de trabalho e o `ragon` continuam a funcionar na própria máquina. Se a adicionou com a 0.9.11 ou uma versão anterior, execute `ragon-admin node add` novamente no nó principal quando as duas máquinas tiverem esta versão.
- **O seu navegador pessoal não é tocado num nó.** Mesmo quando trabalha diretamente num nó com ecrã, as sessões de navegador numa máquina com um ficheiro `node-id` agora usam sempre o navegador limpo do Ragon, em vez de se ligarem ao seu próprio navegador.
- **Os resultados das tarefas agendadas só vão para um telefone emparelhado quando o ativa para essa tarefa.** Depois de atualizar, os relatórios para o telefone das automatizações ficam desativados por predefinição; adicione `bridge = true` no início de `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` mostra o identificador) em cada tarefa que deva enviar resultados para o seu telefone.

### Problemas conhecidos

- **O advisor em dois DGX Spark lê devagar as perguntas longas.** Agora mantém os seus pesos em 8 bits, o que escreve mais depressa mas lê uma pergunta cerca de 1,8 vezes mais devagar do que com 16 bits: 206 s contra 116 s para 40 000 tokens (dois DGX Spark, medianas de dez perguntas; [todos os números](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). A próxima versão corrige isto. Se faz sobretudo perguntas longas, defina `advisor_8bit_weights = false` em `[features]` na configuração do Dreamference das duas máquinas e execute `ragon-admin advisor setup` novamente em ambas.
- **Nenhuma nova aplicação de ambiente de trabalho para Windows on Arm.** Esta versão não tem aplicação de ambiente de trabalho para computadores Windows com processador Arm; uma aplicação que já tem fica como está, sem ser alterada nem removida. O programa de terminal `ragon` está incluído para estes computadores.
