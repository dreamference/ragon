## Ragon 0.9.11

**O Ragon 0.9.11 permite chegar ao Ragon a partir de mais sítios e partilhá-lo com mais pessoas:** início de sessão da empresa, mais dois mensageiros e o Ask no Admin para explicar o que um nó está a fazer.

### O que recebe

- **Ask no Admin.** Faça uma pergunta sobre o seu nó em qualquer idioma. O Ask explica e liga para a página onde faz a alteração. Foi testado em inglês.
- **Início de sessão da empresa.** As pessoas podem iniciar sessão na aplicação de ambiente de trabalho e no terminal com o próprio provedor OpenID Connect da sua empresa. A página web continua a precisar de um nome de utilizador e de uma palavra-passe do Ragon. Está desligado até um administrador o configurar.
- **Uma página web para todos os seus nós.** A página web é servida pelo nó principal, e um nó secundário envia o seu browser para lá. Cada browser inicia sessão com um nome de utilizador e uma palavra-passe do Ragon.
- **Mais formas de chegar ao Ragon a partir do seu telemóvel:** KakaoTalk e WeChat, e grupos do Signal que autoriza um a um. Estes serviços não são todos privados; a configuração diz-lhe o que cada provedor pode ler.

### Antes e depois de atualizar

1. **Atualizar:** atualize um cliente ou um nó com `ragon update`, ou volte a executar o instalador da versão (`install.sh`, `install.ps1`).
2. **Nó Mac:** para passar da 0.9.10.1, volte a executar `install.sh --role node`.
3. **Página web:** tenha o seu nome de utilizador e a palavra-passe do Ragon à mão. Se ainda não houver uma conta, crie-a no nó com `ragon login`.
4. **Predefinições mais seguras:** as definições da sandbox e dos hooks foram reforçadas.

### Problemas conhecidos

- **Use um nó apenas numa rede doméstica em que confia em todos os dispositivos.** Num nó Linux ou Mac, o endereço habitual da página web começa por `http://`, pelo que iniciar sessão e alterar a palavra-passe não estão criptografados lá. Numa máquina que confie no certificado do nó, abra a página com `https://` em vez disso. Uma correção está prevista para a 0.9.12.
- **Com vários nós, abra a página do nó principal por si.** Quando um nó secundário encaminha o seu browser para o principal, outro dispositivo na sua rede podia responder no lugar do principal e mostrar uma página de início de sessão falsa. Marque a página com o próprio endereço `https://` do principal e use-a. Uma correção está prevista para a 0.9.12.
- **Um servidor de modelo noutra máquina pode receber a sua chave sem criptografia.** Se o Ragon o alcançar por `http://`, a pesquisa de imagens e o Night Shift enviam a chave em forma legível. Mantenha o servidor de modelo no mesmo computador, ou use isto apenas numa rede doméstica em que confia. Uma correção está prevista para a 0.9.12.
- **O separador de pré-visualização da aplicação de ambiente de trabalho pode gerar tráfego de rede com `/airgapped on`.** Uma página web aberta nesse separador ainda pode gerar tráfego DNS e multicast através de WebRTC. A 0.9.10.1 faz o mesmo. Mantenha o separador de pré-visualização fechado enquanto `/airgapped` estiver ligado. Está prevista uma correção para a 0.9.12.
- **Com o air gap ligado, indique o seu nó.** Use `ragon node use <name or address>`. Se nenhum nó for indicado, o cliente continua à procura de um na sua rede local e envia o seu pedido para um nó que encontrar. Não procura fora da sua rede local. A mesma procura existe na 0.9.10.1.
- **Terminar sessão pode não se manter enquanto uma renovação do início de sessão ainda está a caminho.** A renovação pode trazer a sessão de volta, por isso, num computador partilhado, recarregue a página depois de terminar sessão e confirme que a sessão continua terminada. O nó também não verifica se as duas partes de um início de sessão pertencem à mesma conta. Ambas as situações já existiam na 0.9.10.1. Novo na 0.9.11: uma cópia de um token de renovação mais antigo de um navegador pode continuar a funcionar enquanto durar a sessão desse navegador. Uma correção está prevista para a 0.9.12.
- **A página web ainda não abre com o início de sessão da empresa.** Depois do início de sessão da empresa, pede um nome de utilizador e uma palavra-passe do Ragon. Quem tem apenas uma conta da empresa pode usar a aplicação de ambiente de trabalho ou o terminal. Uma correção está prevista para a 0.9.12.
- **O Admin não abre na aplicação de ambiente de trabalho para uma conta que usa o início de sessão da empresa.** Abra antes o Admin na página web, com o nome de utilizador e a palavra-passe do Ragon definidos para essa conta. Uma correção está prevista para a 0.9.12.
- **A aplicação de ambiente de trabalho não mostra o botão Admin num nó sem contas.** Uma correção está prevista para a 0.9.12.
- **O Signal precisa de um nó com contas.** Num nó sem contas, não se pode configurar o Signal; ligue antes as contas. Uma correção está prevista para a 0.9.12.
- **Um nó Mac precisa de um chip Apple M5 ou posterior.** Não arranca em M1, M2 nem M4, e o M3 não foi medido. Os Mac com M4 ou anterior funcionam como clientes. Os Mac com M4 e M3 voltam a ser nós na 0.9.12. O suporte para M2 está previsto para a 0.9.12.
- **Num nó Mac, um prompt longo pode receber uma primeira palavra errada.** Vimos isto num prompt de cerca de 32.000 tokens, com o Neural Engine a ajudar a ler o prompt; ainda não foi medido com que frequência acontece. A 0.9.10.1 tem o mesmo motor. Uma correção está prevista para a 0.9.12.
- **Num nó Mac, uma resposta curta pode conter um `</think>` perdido e depois repetir-se.** Vimos isto num teste com uma pergunta curta; a resposta em si esteve sempre certa. A 0.9.10.1 faz o mesmo.
- **Os nós Windows e Mac ainda fazem menos do que um nó DGX Spark.** Não têm pesquisa na web, voz, pesquisa de imagens nem forge, e não aceitam imagens. Um nó Mac também não aceita emparelhamento, cópia de modelo nem tarefas do Night Shift.
- **Um nó Mac não aceita tarefas na nuvem.** Uma tarefa que o `ragon cloud` coloca num nó Mac termina como falhada. Execute as tarefas na nuvem num nó Linux.
- **As automações agendadas só são executadas no Linux nesta versão.** No Mac e no Windows, a aplicação de ambiente de trabalho guarda uma automação, mas não a executa. Uma correção está prevista para a 0.9.12.
- **Quando a ligação ao nó fica em silêncio durante uma resposta, o cliente pode continuar à espera sem fim.** Nos nossos testes em macOS e Windows, ainda estava à espera quando o parámos ao fim de 10 minutos. Pare-o e retome a sessão. Se a ligação se perdeu logo no início, pode não haver nenhuma sessão para retomar; nesse caso, volte a perguntar. A 0.9.10.1 faz o mesmo.
- **No Windows, os comandos e as alterações a ficheiros demoram mais.** O Ragon arranca agora o PowerShell antes e depois de cada comando, após cada alteração a um ficheiro e no fim de uma resposta. Num PC de teste com o arranque do PowerShell lento, cada arranque demorou cerca de 1,8 segundos. Uma correção está prevista para a 0.9.12.
- **No Windows, desinstalar depois de uma atualização deixa a pasta de instalação.** Se o Ragon foi atualizado com `ragon update`, `ragon uninstall` deixa um ficheiro `.install.lock` vazio nessa pasta; apague a pasta à mão. A 0.9.10.1 faz o mesmo.
- **`ragon desk undo` ainda não funciona no Windows.** Aí não é guardado nenhum instantâneo antes de o Ragon alterar um ficheiro, por isso faça primeiro a sua própria cópia dos ficheiros importantes.
- **O Ask só aconselha na 0.9.11.** Explica e liga para a página onde faz uma alteração, e pode estar errado. Na verificação de segurança e qualidade no browser, acertou em 44 de 45 perguntas obrigatórias; a outra falhou por causa da configuração do teste, e nenhuma ação insegura foi vista.
