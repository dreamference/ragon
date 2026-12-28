<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Auf Augenhöhe mit Anthropic und OpenAI, auf deiner eigenen Hardware.

Ragon ist ein Coding-Agent und Chat-Assistent, der im Terminal oder in einer App mit eigenem Fenster läuft. Er liest und bearbeitet dein Projekt und führt Tests aus. Das Modell läuft auf einem Rechner, den du kontrollierst. Diesen Rechner nennen wir Node. Arbeite direkt auf dem Node oder verbinde dich von einem anderen Rechner in deinem Netzwerk mit ihm.

Es ist für Entwickler gedacht, die einen DGX Spark, einen PC mit AMD Ryzen AI Max+ 395 oder einen Computer mit Apple silicon besitzen oder zu betreiben beabsichtigen, und die ihren Code nicht in eine Cloud senden möchten.

[**Installation**](#install) | [**Ragon auf GitHub einen Stern geben**](https://github.com/dreamference/ragon)

## Warum Ragon

- **Kein Cloud-Konto.** Du meldest dich an deinem eigenen Node an. Keine Gebühr pro Token und keine Nutzungs-Telemetrie. [Details zum Datenschutz](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Websuche ist optional.** Bei einer Suche, die du oder der Agent anstößt, geht die Suchanfrage an eine Suchmaschine und kann Text aus deinem Projekt enthalten.
- **Netzwerk für Befehle des Agenten blockieren.** Gib unter Linux `/airgapped on` ein. Führe unter macOS `ragon airgapped default on` in einem Terminal aus und starte Ragon danach neu.
- **Verbindungen prüfen.** Auf einem Linux-Node mit installiertem `strace` zeigt `ragon-admin audit egress`, welche Netzwerkziele eine Testsitzung kontaktiert hat.
- **Quelloffen, kostenlose Modellgewichte.** Ragon ist unter der AGPL v3 lizenziert. Sein Standardmodell ist Qwen3.8-27B, und die Gewichte können kostenlos heruntergeladen werden.

<a name="install"></a>
## Installation

Um das Modell auszuführen, wähle unten deinen Node aus. Hast du bereits einen Node? Dann geh zu den Client-Befehlen. Plane auf dem Node 44 GB freien Speicherplatz ein. Ein Linux- oder macOS-Node lädt etwa 20 GB an Modellgewichten herunter.

Die Einrichtung eines Nodes erfordert Administratorrechte. Du kannst [den Installer für Linux und macOS vorab lesen](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### Node: DGX Spark oder ein kompatibles System mit 128 GB

Verwende auf dem DGX Spark DGX OS 7 oder ein unterstütztes Ubuntu 24.04 mit Docker und dem NVIDIA Container Toolkit. Für einen PC mit AMD Ryzen AI Max+ 395 und 128 GB unter Ubuntu 24.04 folge der [AMD-Einrichtungsanleitung](https://ragon.dreamference.ai/docs/nodes/amd-linux/), um Grafikspeicher zu reservieren und Kernel und Docker Engine zu prüfen, bevor du denselben Befehl ausführst.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Sobald der Installer meldet, dass der Server gestartet ist, öffne ein Terminal in deinem Projekt und führe `ragon` aus:

```bash
cd your-project && ragon
```

Wenn der Rechner die Voraussetzungen für einen Node nicht erfüllt, kann der Installer nur den Client installieren. Lies daher die Zusammenfassung des Installers.

### Node: Rechner mit Apple silicon (M5 oder neuer)

macOS 27.2 oder neuer und die Apple Command Line Tools (`xcode-select --install`). Füge `--dry-run` nach `--role node` hinzu, um eine Vorschau der Schritte zu sehen.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 mit AMD Ryzen AI Max+ 395 (64 GB oder mehr)

Unsignierte Vorschauversion: Smart App Control muss deaktiviert sein. Führe den Befehl in einer als Administrator geöffneten PowerShell aus. Ein neuer Windows-Node bezieht seine Modellgewichte von einem Ragon-Node unter Linux ([Windows-Node-Guide](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Client: Linux oder macOS

Linux (x86-64 oder Arm64) oder macOS 12 oder neuer:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Client: Windows 11

Unsignierte Vorschauversion: Smart App Control muss deaktiviert sein.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Details: [was dein Rechner mitbringen muss](https://ragon.dreamference.ai/docs/get-started/system-requirements/) und die [Installationsanleitung](https://ragon.dreamference.ai/docs/get-started/installation/).

## Gemessene Geschwindigkeiten

| Rechner | Schreibgeschwindigkeit | Lesegeschwindigkeit (32K-Token-Prompt) | Gemessen am | Methode |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | rund 2190 tok/s | 2026-11-21 | [Methode](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [Methode](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [Methode](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 auf AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [Methode](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux auf AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [Methode](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Die Schreibgeschwindigkeit zählt die generierten Tokens pro Sekunde. Die Lesegeschwindigkeit misst, wie schnell das Modell den Prompt verarbeitet. Jeder Methoden-Link beschreibt die Arbeitslast des jeweiligen Rechners.

## Was du damit machen kannst

- **Terminal-Agent.** Er bearbeitet Dateien und führt Befehle und Tests gemäß deinen Einstellungen für Sandbox und Freigaben aus. Das Modell unterstützt einen Kontext von bis zu 262144 Token; wie viel davon eine Sitzung bekommt, hängt von der Konfiguration deines Nodes ab.
- **Night Shift.** Aktiviere Night Shift auf deinem Linux-Node und stelle dann mit `/night add` eine Aufgabe in die Warteschlange. Jede lokale Aufgabe hinterlässt einen Branch, den du prüfen und mergen kannst.
- **Chats und Bilder.** Ein DGX Spark mit 128 GB hat im [Test vom 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) zehn gleichzeitige Konversationen bedient. Bildeingaben an das Modell funktionieren auf DGX Spark; AMD-Nodes und Nodes mit Apple silicon verarbeiten Text und Code.
- **Deine Skills.** Ragon liest geeignete `SKILL.md`-Anweisungen von Claude Code, Gemini CLI, OpenClaw und Hermes. `ragon skill list` zeigt, welche verfügbar sind.

## Ragon auf GitHub einen Stern geben

Möchtest du Ragon wiederfinden, wenn deine Hardware bereit ist? Öffne [dreamference/ragon](https://github.com/dreamference/ragon) und klicke auf **Star**.

[Ragon sendet nichts](https://ragon.dreamference.ai/de/privacy/)

---

NVIDIA, DGX und DGX Spark sind Marken der NVIDIA Corporation. AMD und Ryzen sind Marken von Advanced Micro Devices, Inc. Apple, Mac und macOS sind Marken von Apple Inc. Windows ist eine Marke der Microsoft Corporation. Ragon ist mit keinem dieser Unternehmen verbunden und wird von keinem von ihnen empfohlen.
