## Ragon 0.9.11.1

**O Ragon 0.9.11.1 corrige uma falha que podia apagar um arquivo durante uma edição.** Todo o resto é igual ao 0.9.11.

### Corrigido

- **Uma edição não apaga mais o arquivo.** Quando o modelo escrevia uma edição que movia um arquivo para o próprio caminho, o Ragon apagava o arquivo e mesmo assim informava sucesso. Agora isso é uma edição normal, e o arquivo permanece.
- **Uma edição para antes de perder texto.** Se uma etapa de uma edição fosse substituir ou apagar o que outra etapa escreveu ou ainda precisa usar, o Ragon recusa a edição e não muda nada.

### Antes e depois de atualizar

1. **Atualize todos os computadores em que você usa o Ragon:** execute `ragon update` ou execute o instalador de novo (`install.sh`, `install.ps1`).
2. **Se um arquivo foi apagado em uma sessão, abra uma nova sessão depois da atualização.** A atualização não recupera arquivos apagados.

### Problemas conhecidos

- Os problemas conhecidos do 0.9.11 também valem para esta versão, exceto o arquivo apagado. Veja as [notas do 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
