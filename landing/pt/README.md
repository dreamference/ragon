<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Ao nível da Anthropic e da OpenAI no seu próprio hardware.

O Ragon é um agente de programação e assistente de chat que funciona no terminal ou em um aplicativo com janela própria. Ele lê e edita seu projeto e executa testes. O modelo roda em um computador que você controla, chamado de nó. Trabalhe no próprio nó ou conecte-se a ele a partir de outro computador na sua rede.

É para desenvolvedores que possuem, ou planejam usar, um DGX Spark, um PC com AMD Ryzen AI Max+ 395 ou um computador com Apple silicon, e que não querem enviar seu código para a nuvem.

[**Instalar**](#install) | [**Dar uma estrela ao Ragon no GitHub**](https://github.com/dreamference/ragon)

## Por que o Ragon

- **Sem conta na nuvem.** Você faz login no seu próprio nó. Sem cobrança por token e sem telemetria de uso. [Detalhes de privacidade](https://ragon.dreamference.ai/docs/reference/privacy/).
- **A busca na web é opcional.** Quando você ou o agente pede uma busca, a consulta vai para um mecanismo de busca e pode incluir texto do seu projeto.
- **Bloqueie a rede para os comandos do agente.** No Linux, digite `/airgapped on`. No macOS, execute `ragon airgapped default on` em um terminal e depois reinicie o Ragon.
- **Verifique as conexões.** Em um nó Linux com `strace` instalado, `ragon-admin audit egress` mostra quais destinos de rede uma sessão de teste contatou.
- **Código aberto, pesos gratuitos.** O Ragon é licenciado sob a AGPL v3. O modelo padrão dele é o Qwen3.8-27B, e os pesos podem ser baixados gratuitamente.

<a name="install"></a>
## Instalar

Para executar o modelo, escolha abaixo o seu nó. Já tem um nó? Vá para os comandos de cliente. Planeje ter 44 GB de disco livre no nó; um nó Linux ou macOS baixa cerca de 20 GB de pesos do modelo.

A configuração do nó exige acesso de administrador. Você pode [ler o instalador do Linux e do macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh) antes de executá-lo.

### Nó: DGX Spark ou um sistema de 128 GB compatível

No DGX Spark, use o DGX OS 7 ou um Ubuntu 24.04 suportado com o Docker e o NVIDIA Container Toolkit. Para um PC com AMD Ryzen AI Max+ 395 e 128 GB no Ubuntu 24.04, siga o [guia de configuração da AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) para reservar memória gráfica e verificar o kernel e o Docker Engine antes de executar o mesmo comando.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Quando o instalador informar que o servidor foi iniciado, abra um terminal no seu projeto e execute `ragon`:

```bash
cd your-project && ragon
```

Se a máquina não se qualificar como nó, o instalador pode instalar apenas o cliente; por isso, leia o resumo do instalador.

### Nó: computador com Apple silicon M5 ou posterior

macOS 27.2 ou posterior e as Apple Command Line Tools (`xcode-select --install`). Acrescente `--dry-run` depois de `--role node` para ver uma prévia das etapas.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Nó: Windows 11 com AMD Ryzen AI Max+ 395 (64 GB ou mais)

Versão prévia não assinada: o Smart App Control precisa estar desativado. Execute em um PowerShell aberto como administrador. Um novo nó Windows recebe os pesos do modelo de um nó do Ragon no Linux ([guia do nó Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Cliente: Linux ou macOS

Linux (x86-64 ou Arm64), ou macOS 12 ou posterior:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Cliente: Windows 11

Versão prévia não assinada: o Smart App Control precisa estar desativado.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Detalhes: [o que sua máquina precisa ter](https://ragon.dreamference.ai/docs/get-started/system-requirements/) e o [guia de instalação](https://ragon.dreamference.ai/docs/get-started/installation/).

## Velocidades medidas

| Máquina | Velocidade de escrita | Velocidade de leitura (prompt de 32K tokens) | Medido em | Método |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | cerca de 2190 tok/s | 2026-11-21 | [método](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [método](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [método](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 em AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [método](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux em AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [método](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

A velocidade de escrita conta os tokens gerados por segundo. A velocidade de leitura mede a rapidez com que o modelo processa o prompt. Cada link de método descreve a carga de trabalho da máquina.

## O que você pode fazer com ele

- **Agente de terminal.** Ele edita arquivos e executa comandos e testes de acordo com suas configurações de sandbox e de aprovação. O modelo suporta até 262144 tokens de contexto; o que uma sessão recebe depende da configuração do seu nó.
- **Night Shift.** Ative-o no seu nó Linux e depois coloque uma tarefa na fila com `/night add`. Cada tarefa local deixa um branch para você revisar e fazer merge.
- **Chats e imagens.** Um DGX Spark de 128 GB atendeu dez conversas simultâneas no [teste de 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). A entrada de imagens no modelo funciona no DGX Spark; os nós AMD e Apple silicon aceitam texto e código.
- **Suas skills.** O Ragon lê as instruções `SKILL.md` elegíveis do Claude Code, do Gemini CLI, do OpenClaw e do Hermes. `ragon skill list` mostra quais estão disponíveis.

## Dê uma estrela ao Ragon no GitHub

Quer encontrar o Ragon de novo quando seu hardware estiver pronto? Abra [dreamference/ragon](https://github.com/dreamference/ragon) e clique em **Star**.

[O Ragon não envia nada](https://ragon.dreamference.ai/pt/privacy/)

---

NVIDIA, DGX e DGX Spark são marcas comerciais da NVIDIA Corporation. AMD e Ryzen são marcas comerciais da Advanced Micro Devices, Inc. Apple, Mac e macOS são marcas comerciais da Apple Inc. Windows é uma marca comercial da Microsoft Corporation. O Ragon não tem vínculo com nenhuma dessas empresas nem é endossado por elas.
