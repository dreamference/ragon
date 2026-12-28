<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Rivalisez avec Anthropic et OpenAI sur votre propre matériel.

Ragon est un agent de codage et un assistant de conversation, dans un terminal ou dans une application dotée de sa propre fenêtre. Il lit et modifie votre projet, et exécute les tests. Le modèle s'exécute sur un ordinateur que vous contrôlez, appelé un nœud. Travaillez sur le nœud lui-même, ou connectez-vous-y depuis un autre ordinateur de votre réseau.

C'est pour les développeurs qui possèdent, ou prévoient de faire tourner, un DGX Spark, un PC AMD Ryzen AI Max+ 395 ou un ordinateur Apple silicon, et qui ne veulent pas envoyer leur code dans le cloud.

[**Installer**](#install) | [**Mettre une étoile à Ragon sur GitHub**](https://github.com/dreamference/ragon)

## Pourquoi Ragon

- **Pas de compte cloud.** Vous vous connectez à votre propre nœud. Aucuns frais par token et aucune télémétrie d'utilisation. [Détails sur la confidentialité](https://ragon.dreamference.ai/docs/reference/privacy/).
- **La recherche web est facultative.** Lorsqu'une recherche est demandée, par vous ou par l'agent, la requête est envoyée à un moteur de recherche et peut contenir du texte de votre projet.
- **Bloquez le réseau pour les commandes de l'agent.** Sous Linux, saisissez `/airgapped on`. Sous macOS, exécutez `ragon airgapped default on` dans un terminal, puis redémarrez Ragon.
- **Vérifiez les connexions.** Sur un nœud Linux où `strace` est installé, `ragon-admin audit egress` affiche quelles destinations réseau une session de test a contactées.
- **Code source ouvert, poids du modèle téléchargeables gratuitement.** Ragon est sous licence AGPL v3. Son modèle par défaut est Qwen3.8-27B et ses poids sont disponibles en téléchargement gratuit.

<a name="install"></a>
## Installer

Pour exécuter le modèle, choisissez votre nœud ci-dessous. Vous avez déjà un nœud ? Passez aux commandes du client. Prévoyez 44 GB d'espace disque libre sur un nœud ; un nœud Linux ou macOS télécharge environ 20 GB de poids du modèle.

La configuration d'un nœud nécessite un accès administrateur. Vous pouvez commencer par [lire l'installateur Linux et macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### Nœud : DGX Spark ou un système compatible doté de 128 GB

Sur DGX Spark, utilisez DGX OS 7 ou une version prise en charge d'Ubuntu 24.04, avec Docker et le NVIDIA Container Toolkit. Pour un PC AMD Ryzen AI Max+ 395 avec 128 GB sous Ubuntu 24.04, suivez le [guide de configuration AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) pour réserver la mémoire graphique et vérifier le noyau et Docker Engine avant d'exécuter la même commande.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Lorsque l'installateur indique que le serveur a démarré, ouvrez un terminal dans votre projet et lancez `ragon` :

```bash
cd your-project && ragon
```

Si la machine ne remplit pas les conditions requises pour servir de nœud, l'installateur peut n'installer que le client ; lisez donc son récapitulatif.

### Nœud : ordinateur Apple silicon avec M5 ou plus récent

macOS 27.2 ou version ultérieure, avec les Apple Command Line Tools (`xcode-select --install`). Ajoutez `--dry-run` après `--role node` pour prévisualiser les étapes.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Nœud : Windows 11 avec AMD Ryzen AI Max+ 395 (64 GB ou plus)

Version préliminaire non signée : Smart App Control doit être désactivé. Exécutez la commande dans une fenêtre PowerShell ouverte en tant qu'administrateur. Un nouveau nœud Windows récupère les poids de son modèle depuis un nœud Ragon Linux ([guide du nœud Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Client : Linux ou macOS

Linux (x86-64 ou Arm64), ou macOS 12 ou version ultérieure :

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Client : Windows 11

Version préliminaire non signée : Smart App Control doit être désactivé.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Plus de détails : [ce dont votre machine a besoin](https://ragon.dreamference.ai/docs/get-started/system-requirements/) et le [guide d'installation](https://ragon.dreamference.ai/docs/get-started/installation/).

## Vitesses mesurées

| Machine | Vitesse d'écriture | Vitesse de lecture (prompt de 32K tokens) | Mesuré le | Méthode |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | environ 2190 tok/s | 2026-11-21 | [méthode](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [méthode](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [méthode](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 sur AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [méthode](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux sur AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [méthode](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

La vitesse d'écriture compte les tokens générés par seconde. La vitesse de lecture mesure la rapidité avec laquelle le modèle traite le prompt. Chaque lien de méthode décrit la charge de travail de la machine.

## Ce que vous pouvez en faire

- **Agent dans le terminal.** Il modifie des fichiers et exécute des commandes et des tests selon vos paramètres de bac à sable et d'approbation. Le modèle prend en charge jusqu'à 262144 tokens de contexte ; ce dont dispose une session dépend de la configuration de votre nœud.
- **Night Shift.** Activez-le sur votre nœud Linux, puis mettez une tâche en file d'attente avec `/night add`. Chaque tâche locale laisse une branche que vous pourrez examiner et fusionner.
- **Conversations et images.** Un DGX Spark de 128 GB a servi dix conversations simultanées lors du [test 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). L'envoi d'images au modèle fonctionne sur DGX Spark ; les nœuds AMD et Apple silicon acceptent du texte et du code.
- **Vos compétences.** Ragon lit les instructions `SKILL.md` éligibles de Claude Code, Gemini CLI, OpenClaw et Hermes. `ragon skill list` affiche celles qui sont disponibles.

## Mettre une étoile à Ragon sur GitHub

Vous voulez retrouver Ragon quand votre matériel sera prêt ? Ouvrez [dreamference/ragon](https://github.com/dreamference/ragon) et sélectionnez **Star**.

[Ragon n'envoie rien](https://ragon.dreamference.ai/fr/privacy/)

---

NVIDIA, DGX et DGX Spark sont des marques de NVIDIA Corporation. AMD et Ryzen sont des marques d’Advanced Micro Devices, Inc. Apple, Mac et macOS sont des marques d’Apple Inc. Windows est une marque de Microsoft Corporation. Ragon n’est affilié à aucune de ces entreprises et aucune d’elles ne le recommande.
