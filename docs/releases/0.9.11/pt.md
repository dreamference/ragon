## Ragon 0.9.11

**O Ragon 0.9.11 permite chegar ao Ragon a partir de mais sítios e partilhá-lo com mais pessoas:** início de sessão da empresa, mais dois mensageiros, sessões que correm em qualquer um dos seus nós, e o Ask no Admin para explicar o que um nó está a fazer.

### O que recebe

- **Ask no Admin.** Faça uma pergunta sobre o seu nó em qualquer idioma. O Ask explica e liga para a página onde faz a alteração. Foi testado em inglês.
- **Início de sessão da empresa.** As pessoas podem iniciar sessão com o próprio provedor OpenID Connect da sua empresa. Está desligado até um administrador o configurar.
- **Uma página web para todos os seus nós.** A página web é servida pelo nó principal, e um nó secundário envia o seu browser para lá. Cada browser inicia sessão com um nome de utilizador e uma palavra-passe do Ragon.
- **Mais formas de chegar ao Ragon a partir do seu telemóvel:** KakaoTalk e WeChat, e grupos do Signal que autoriza um a um. Estes serviços não são todos privados; a configuração diz-lhe o que cada provedor pode ler.
- **Sessões em qualquer nó.** Com mais do que um nó, o `ragon --remote` escolhe onde uma sessão corre, e pode ver as sessões de todos os seus nós num só sítio.
- **Mais Macs podem ser um nó.** Os Mac M3 e M4 com pelo menos 48 GB passam agora a ser aceites; espera-se que respondam mais devagar do que um M5, o que ainda não está provado nem medido.

### Antes e depois de atualizar

1. **Atualizar:** atualize um cliente ou um nó com `ragon update`, ou volte a executar o instalador da versão (`install.sh`, `install.ps1`).
2. **Nó Mac:** para passar da 0.9.10.1, volte a executar `install.sh --role node`.
3. **Página web:** tenha o seu nome de utilizador e a palavra-passe do Ragon à mão. Se ainda não houver uma conta, crie-a no nó com `ragon login`.

### Problemas conhecidos

- **Use um nó apenas numa rede doméstica em que confia em todos os dispositivos.** Num nó Linux ou Mac, o endereço habitual da página web começa por `http://`, pelo que iniciar sessão e alterar a palavra-passe não estão criptografados lá. Numa máquina que confie no certificado do nó, abra a página com `https://` em vez disso. Uma correção está prevista para a 0.9.12.
- **Com vários nós, abra a página do nó principal por si.** Quando um nó secundário encaminha o seu browser para o principal, outro dispositivo na sua rede podia responder no lugar do principal e mostrar uma página de início de sessão falsa. Marque a página com o próprio endereço `https://` do principal e use-a. Uma correção está prevista para a 0.9.12.
- **Um servidor de modelo noutra máquina pode receber a sua chave sem criptografia.** Se o Ragon o alcançar por `http://`, a pesquisa de imagens e o Night Shift enviam a chave em forma legível. Mantenha o servidor de modelo no mesmo computador, ou use isto apenas numa rede doméstica em que confia. Uma correção está prevista para a 0.9.12.
- **O separador de pré-visualização da aplicação de ambiente de trabalho pode gerar tráfego de rede com `/airgapped on`.** Uma página web aberta nesse separador ainda pode gerar tráfego DNS e multicast através de WebRTC. A 0.9.10.1 faz o mesmo. Mantenha o separador de pré-visualização fechado enquanto `/airgapped` estiver ligado. Está prevista uma correção para a 0.9.12.
- **Terminar sessão pode não se manter enquanto uma renovação do início de sessão ainda está a caminho.** A renovação pode trazer a sessão de volta, por isso, num computador partilhado, recarregue a página depois de terminar sessão e confirme que a sessão continua terminada. O nó também não verifica se as duas partes de um início de sessão pertencem à mesma conta. Ambas as situações já existiam na 0.9.10.1. Novo na 0.9.11: uma cópia de um token de renovação mais antigo de um navegador pode continuar a funcionar enquanto durar a sessão desse navegador. Uma correção está prevista para a 0.9.12.
- **O Signal precisa de um nó com contas.** Num nó sem contas, não se pode configurar o Signal; ligue antes as contas. Uma correção está prevista para a 0.9.12.
- **Um nó Mac precisa de um chip Apple M3 ou posterior.** Não arranca em M1 nem em M2. O suporte para M2 está previsto para a 0.9.12.
- **Os nós Windows e Mac ainda fazem menos do que um nó DGX Spark.** Não têm pesquisa na web, voz, pesquisa de imagens nem forge, e não aceitam imagens. Um nó Mac também não aceita emparelhamento, cópia de modelo nem tarefas do Night Shift.
- **No Windows, desinstalar depois de uma atualização deixa a pasta de instalação.** Se o Ragon foi atualizado com `ragon update`, `ragon uninstall` deixa um ficheiro `.install.lock` vazio nessa pasta; apague a pasta à mão. A 0.9.10.1 faz o mesmo.
- **`ragon desk undo` ainda não funciona no Windows.** Aí não é guardado nenhum instantâneo antes de o Ragon alterar um ficheiro, por isso faça primeiro a sua própria cópia dos ficheiros importantes.
- **O Ask só aconselha na 0.9.11.** Explica e liga para a página onde faz uma alteração, e pode estar errado. Na verificação de segurança e qualidade no browser, acertou em 44 de 45 perguntas obrigatórias; a outra falhou por causa da configuração do teste, e nenhuma ação insegura foi vista.
