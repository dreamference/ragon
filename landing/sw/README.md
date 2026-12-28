<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Linganisha na Anthropic na OpenAI kwenye vifaa unavyomiliki.

Ragon ni wakala wa uprogramu na msaidizi wa mazungumzo. Unaweza kuitumia kwenye terminal au katika programu yenye dirisha lake. Husoma na kuhariri mradi wako na kuendesha majaribio. Modeli huendeshwa kwenye kompyuta unayoidhibiti, inayoitwa nodi. Unaweza kufanya kazi moja kwa moja kwenye nodi au kuunganisha kompyuta nyingine kwenye nodi hiyo kupitia mtandao wako.

Hii ni kwa wasanidi programu wanaomiliki au wanaopanga kuendesha DGX Spark, kompyuta yenye AMD Ryzen AI Max+ 395 au kompyuta yenye Apple silicon, na wasiotaka kutuma msimbo wao kwenye wingu.

[**Sakinisha**](#install) | [**Ipe Ragon nyota kwenye GitHub**](https://github.com/dreamference/ragon)

## Kwa nini Ragon

- **Hakuna akaunti ya wingu.** Unaingia kwenye nodi yako mwenyewe. Hakuna ada ya kila token, wala hakuna telemetri ya matumizi. [Maelezo ya faragha](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Utafutaji wa wavuti ni wa hiari.** Wewe au wakala unapoomba utafutaji, maneno ya utafutaji hutumwa kwa injini ya utafutaji na yanaweza kujumuisha maandishi kutoka kwenye mradi wako.
- **Zuia mtandao kwa amri za wakala.** Kwenye Linux, ingiza `/airgapped on`. Kwenye macOS, endesha `ragon airgapped default on` ndani ya terminal, kisha anzisha Ragon upya.
- **Kagua miunganisho.** Kwenye nodi ya Linux yenye `strace` iliyosakinishwa, `ragon-admin audit egress` inaonyesha anwani za mtandao ambazo kipindi cha majaribio kiliwasiliana nazo.
- **Chanzo wazi, uzito wa modeli bila malipo.** Leseni ya Ragon ni AGPL v3. Modeli yake chaguomsingi ni Qwen3.8-27B, na uzito wake unaweza kupakuliwa bila malipo.

<a name="install"></a>
## Sakinisha

Ili kuendesha modeli, chagua nodi yako hapa chini. Tayari una nodi? Nenda kwenye amri za mteja. Panga nafasi isiyo tumika ya diski ya 44 GB kwenye nodi; nodi ya Linux au macOS hupakua takriban 20 GB za uzito wa modeli.

Usanidi wa nodi unahitaji ruhusa ya msimamizi. Unaweza [kusoma kisakinishi cha Linux na macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh) kwanza.

### Nodi: DGX Spark au mfumo unaooana wenye 128 GB

Kwenye DGX Spark, tumia DGX OS 7 au Ubuntu 24.04 inayoauniwa, pamoja na Docker na NVIDIA Container Toolkit. Kwa kompyuta ya AMD Ryzen AI Max+ 395 yenye 128 GB inayotumia Ubuntu 24.04, fuata [mwongozo wa usanidi wa AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) ili kutenga kumbukumbu ya michoro na kukagua kernel na Docker Engine kabla ya kuendesha amri ile ile.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Kisakinishi kinaporipoti kwamba seva imeanza, fungua terminal ndani ya mradi wako na uendeshe `ragon`:

```bash
cd your-project && ragon
```

Ikiwa kompyuta haitimizi masharti ya kuwa nodi, kisakinishi kinaweza kusakinisha mteja tu, kwa hivyo soma muhtasari wake.

### Nodi: Kompyuta ya Apple silicon yenye M5 au ya baadaye

macOS 27.2 au ya baadaye, na Apple Command Line Tools (`xcode-select --install`). Ongeza `--dry-run` baada ya `--role node` ili kuona hatua hizo awali.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Nodi: Windows 11 yenye AMD Ryzen AI Max+ 395 (64 GB au zaidi)

Toleo la awali lisilo na saini: Smart App Control lazima iwe imezimwa. Endesha ndani ya PowerShell iliyofunguliwa kwa haki za msimamizi. Nodi mpya ya Windows hupata uzito wa modeli yake kutoka kwa nodi ya Ragon ya Linux ([mwongozo wa nodi ya Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Mteja: Linux au macOS

Linux (x86-64 au Arm64), au macOS 12 au ya baadaye:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Mteja: Windows 11

Toleo la awali lisilo na saini: Smart App Control lazima iwe imezimwa.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Maelezo: [kinachohitajika na kompyuta yako](https://ragon.dreamference.ai/docs/get-started/system-requirements/) na [mwongozo wa usakinishaji](https://ragon.dreamference.ai/docs/get-started/installation/).

## Kasi zilizopimwa

| Mashine | Kasi ya kuandika | Kasi ya kusoma (prompt yenye token 32K) | Imepimwa | Mbinu |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | karibu 2190 tok/s | 2026-11-21 | [mbinu](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [mbinu](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [mbinu](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 kwenye AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [mbinu](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux kwenye AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [mbinu](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Kasi ya kuandika huhesabu token zinazotengenezwa kwa sekunde. Kasi ya kusoma hupima modeli inavyoshughulikia prompt kwa haraka. Kila kiungo cha mbinu kinaeleza mzigo wa kazi wa mashine hiyo.

## Unachoweza kufanya nayo

- **Wakala wa terminal.** Huhariri faili na kuendesha amri na majaribio chini ya mipangilio yako ya sandbox na ya idhini. Modeli huauni muktadha wa hadi token 262,144; kile kikao kinachopata kinategemea usanidi wa nodi yako.
- **Night Shift.** Washa kwenye nodi yako ya Linux, kisha uweke kazi kwenye foleni kwa kutumia `/night add`. Kila kazi ya ndani huacha tawi ambalo utakagua na kuunganisha.
- **Mazungumzo na picha.** DGX Spark ya 128 GB ilihudumia mazungumzo kumi kwa wakati mmoja katika [jaribio la 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). Kuingiza picha kwenye modeli hufanya kazi kwenye DGX Spark; nodi za AMD na Apple silicon hupokea maandishi na msimbo.
- **Stadi zako.** Ragon husoma maagizo ya `SKILL.md` yanayostahili kutoka Claude Code, Gemini CLI, OpenClaw na Hermes. `ragon skill list` inaonyesha yale yaliyopo.

## Ipe Ragon nyota kwenye GitHub

Unataka kupata Ragon tena pale vifaa vyako vitakapokuwa tayari? Fungua [dreamference/ragon](https://github.com/dreamference/ragon) kisha uchague **Star**.

[Ragon haitumi chochote](https://ragon.dreamference.ai/sw/privacy/)

---

NVIDIA, DGX na DGX Spark ni alama za biashara za NVIDIA Corporation. AMD na Ryzen ni alama za biashara za Advanced Micro Devices, Inc. Apple, Mac na macOS ni alama za biashara za Apple Inc. Windows ni alama ya biashara ya Microsoft Corporation. Ragon haina uhusiano rasmi na kampuni hizo, wala haijaidhinishwa na kampuni yoyote kati ya hizo.
