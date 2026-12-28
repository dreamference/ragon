<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Daidai da Anthropic da OpenAI a kan na'urorin da ka mallaka.

Ragon wakilin shirye-shirye ne kuma mataimakin hira ne, yana aiki a cikin terminal ko a cikin manhaja mai tagarta ta musamman. Yana karanta aikinka, yana yin gyare-gyare a ciki, kuma yana gudanar da gwaje-gwaje. Samfurin yana gudana a kan kwamfuta da kake sarrafawa, wadda ake kira node. Ka yi aiki a kan node ɗin kai tsaye, ko ka haɗa da shi daga wata kwamfuta a cibiyar sadarwarka.

Ragon na masu haɓaka software ne waɗanda suke da DGX Spark, ko PC mai AMD Ryzen AI Max+ 395, ko kwamfuta mai Apple silicon, ko kuma suke shirin amfani da ɗaya daga cikin waɗannan na’urori, kuma ba sa son aika lambar shirye-shiryensu zuwa sabis na girgije.

[**Shigarwa**](#install) | [**Ba Ragon tauraro a GitHub**](https://github.com/dreamference/ragon)

## Me ya sa Ragon

- **Babu asusun girgije.** A node ɗinka ne ka ke shiga. Babu kuɗi ga kowane token, kuma babu sa ido kan yadda ake amfani da shi. [Cikakken bayani game da sirri](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Binciken yanar gizo zaɓi ne.** Lokacin da kai ko wakili ke neman bincike, tambayar tana tafiya zuwa injin bincike, kuma tana iya ɗaukar rubutu daga aikinka.
- **Toshi hanyar sadarwa ga umarnin wakili.** A Linux, ka rubuta `/airgapped on`. A macOS, ka gudanar da `ragon airgapped default on` a cikin terminal, sannan ka sake fara Ragon.
- **Ka duba haɗin.** A kan node ɗin Linux da aka shigar da `strace`, `ragon-admin audit egress` yana nuna wuraren cibiyar sadarwa da zaman gwaji ya yi haɗi da su.
- **Buɗaɗɗen tushe, nauyin kyauta.** Ragon yana ƙarƙashin lasisin AGPL v3. Samfurin da aka sanya wa Ragon tun farko shi ne Qwen3.8-27B, kuma sauke nauyin sa kyauta ne.

<a name="install"></a>
## Shigarwa

Don gudanar da samfurin, ka zaɓi node ɗinka a ƙasa. Kana da node ɗinka tun da farko? Ka je sashen umarnin shigar da manhajar client. Ka tanadi sarari na 44 GB a faifan node ɗinka. Node ɗin Linux ko macOS yana sauke kimanin 20 GB na ma’aunan samfurin.

Saitin node na buƙatar haƙƙin mai gudanarwa. Za ka iya [karanta mai shigarwa na Linux da macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh) da farko.

### Node: DGX Spark ko na'urar 128 GB mai dacewa

A kan DGX Spark, ka yi amfani da DGX OS 7 ko Ubuntu 24.04 da ake tallafawa, tare da Docker da NVIDIA Container Toolkit. Don kwamfutar AMD Ryzen AI Max+ 395 mai ƙwaƙwalwa 128 GB da ke amfani da Ubuntu 24.04, ka bi [jagorin saitin AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) don keɓance ƙwaƙwalmar hoto da kuma duba kernel da Docker Engine kafin ka gudanar da wannan umurni guda.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Idan manhajar shigarwa ta nuna cewa sabar ta fara aiki, ka buɗe terminal a babban fayil ɗin aikinka, sannan ka gudanar da `ragon`:

```bash
cd your-project && ragon
```

Idan na’urar ba ta cika sharuɗɗan zama node ba, mai yiwuwa manhajar shigarwa ta shigar da manhajar client kawai. Don haka ka karanta taƙaitaccen bayanin da ta nuna.

### Node: Kwamfutar Apple silicon mai M5 ko sama da haka

Ana buƙatar macOS 27.2 ko sama da haka, da kuma Apple Command Line Tools (`xcode-select --install`). Ka ƙara `--dry-run` bayan `--role node` don duba matakan kafin a yi su.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 da ke da AMD Ryzen AI Max+ 395 (64 GB ko sama da haka)

Siga ta gwaji ce, ba a sa mata hannu ba: dole ne a kashe Smart App Control. Ka gudanar da shi a cikin PowerShell da aka buɗe a matsayin mai gudanarwa. Sabon node ɗin Windows yana samun nauyin samfurinsa daga wani node ɗin Linux da Ragon ke gudana akai ([jagorin node ɗin Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Manhajar client: Linux ko macOS

Linux (x86-64 ko Arm64), ko macOS 12 ko sama da haka:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Manhajar client: Windows 11

Siga ta gwaji ce, ba a sa mata hannu ba: dole ne a kashe Smart App Control.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Cikakken bayani: [abin da na'urarka ke buƙata](https://ragon.dreamference.ai/docs/get-started/system-requirements/) da [jagorin shigarwa](https://ragon.dreamference.ai/docs/get-started/installation/).

## Gudun da aka auna

| Na'ura | Gudun rubutu | Gudun karatu (prompt mai token 32K) | Ranar da aka auna | Hanya |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | kimanin 2190 tok/s | 2026-11-21 | [hanya](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [hanya](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [hanya](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 a kan AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [hanya](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux a kan AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [hanya](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Gudun rubutu yana ƙidaya yawan token da aka samar a kowace daƙiƙa. Gudun karatu yana auna saurin da samfuri ke aiwatar da prompt. Kowace hanyar da aka haɗa tana bayanin nauyin aikin na'urar.

## Abin da za ka iya yi da shi

- **Wakilin terminal.** Yana gyara fayiloli, yana gudanar da umarni da gwaje-gwaje, bisa saitinka na sandbox da na amincewa. Samfuri yana goyon bayan mahalli mai token har zuwa 262,144; abin da zama zai samu ya danganta da saitunan node ɗinka.
- **Night Shift.** Ka kunna shi a kan node ɗinka na Linux, sannan ka saka aiki a jere da `/night add`. Kowane aiki na gida yana barin reshe domin ka duba shi ka haɗa shi.
- **Hirarraki da hotuna.** A [gwajin 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md), DGX Spark mai ƙwaƙwalwar 128 GB ta gudanar da hirarraki goma a lokaci guda. A kan DGX Spark, za ka iya ba samfurin hoto. Node ɗin AMD da na Apple silicon suna karɓar rubutu da lambar shirin kwamfuta.
- **Ƙwarewarka.** Ragon yana karanta umarnin `SKILL.md` da suka cancanta daga Claude Code, Gemini CLI, OpenClaw da Hermes. `ragon skill list` yana nuna waɗanda ke akwai.

## Ba Ragon tauraro a GitHub

Kana son sake samun Ragon lokacin da na'urarka ta shirya? Ka buɗe [dreamference/ragon](https://github.com/dreamference/ragon) ka zaɓi **Star**.

[Ragon ba ya aika komai](https://ragon.dreamference.ai/ha/privacy/)

---

NVIDIA da DGX da DGX Spark alamomin kasuwanci ne na NVIDIA Corporation. AMD da Ryzen alamomin kasuwanci ne na Advanced Micro Devices, Inc. Apple da Mac da macOS alamomin kasuwanci ne na Apple Inc. Windows alamar kasuwanci ce ta Microsoft Corporation. Ragon ba shi da alaƙa da ko ɗaya daga cikin waɗannan kamfanoni, kuma babu wanda ya ba Ragon goyon bayansa.
