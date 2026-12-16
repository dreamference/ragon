## Ragon 0.9.10.1

**O Ragon 0.9.10.1 acrescenta dois nós: um PC com Windows 11 e AMD Ryzen AI Max, e um Mac com Apple silicon (M5 Max, M5 Pro).** Ambos servem o mesmo modelo que os outros nós, e os clientes na sua rede encontram-nos sozinhos. Os motores são os da 0.9.10, sem alterações.

### O que recebe

- **Nó Windows:** `install.ps1 -Role node` instala o nó como um serviço do Windows que arranca com o PC, mesmo sem ninguém com sessão iniciada. Os clientes encontram-no numa rede privada, emparelham-se com ele, executam tarefas nele e entregam-lhe tarefas do Night Shift; um nó DGX Spark pode copiar o seu modelo para ele (`sync-model`, retomado por hash após uma interrupção). O serviço para o motor quando o PC fica com pouca memória e reinicia-o quando a memória volta.
- **Nó Mac com Apple silicon:** `install.sh --role node` no macOS 27.2 ou posterior instala o nó como um serviço do sistema que arranca com o Mac, mesmo sem ninguém com sessão iniciada, e serve o modelo à sua rede local na porta `8000`.
- **Emparelhamento e Night Shift a partir de qualquer cliente:** os clientes Linux, macOS e Windows emparelham-se com um nó e entregam-lhe tarefas do Night Shift apenas com `ragon`, sem `ragon-admin`.

### Antes e depois de atualizar

1. **Atualizar:** atualize um cliente ou um nó Windows com `ragon update`, ou volte a executar o instalador da versão (`install.sh`, `install.ps1`).
2. **Nó Mac:** atualize-o executando novamente `install.sh --role node`; `ragon update` no Mac atualiza apenas o seu próprio cliente.

### Problemas conhecidos

- **Nó Windows sem pesquisa na web, voz, pesquisa de imagens e forge:** o nó serve o modelo, as tarefas e o Night Shift; estas quatro funções chegam na 0.9.11. A pesquisa na web do próprio cliente continua a funcionar.
- **Nó Mac: apenas serve o modelo.** Não executa tarefas, não aceita emparelhamento, cópia de modelo nem tarefas do Night Shift, e ainda não tem pesquisa na web, voz, pesquisa de imagens, forge nem auditoria de rede. Use-o apenas numa rede de confiança: tal como o motor Mac da 0.9.10, não verifica um início de sessão nem uma chave de API na porta `8000`.
- **Memória em repouso no Windows (W2)**: inalterada desde a 0.9.10; um motor inativo com 32K de contexto ocupa 1,1 a 1,5 GiB a mais do que o objetivo.
