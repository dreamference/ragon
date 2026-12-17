## Ragon 0.9.10.1

**Ragon 0.9.10.1 add two nodes: one Windows 11 PC wey get AMD Ryzen AI Max, and one Apple silicon Mac (M5 Max, M5 Pro).** Both of dem dey serve di same model as di oda nodes, and di clients for your network go find dem by demself. Di engines na di ones wey dey 0.9.10, dem no change.

### Wetin You Go Get

- **Windows node:** `install.ps1 -Role node` dey install di node as Windows service wey dey start with di PC, even if nobody sign in. Clients dey find am for private network, pair with am, run jobs for am and give am Night Shift tasks; DGX Spark node fit copy im model go put for am (`sync-model`, e dey continue by hash after e break). Di service dey stop di engine when di PC memory don low, and e go start am again when memory don come back.
- **Apple silicon Mac node:** `install.sh --role node` for macOS 27.2 or newer dey install di node as system service wey dey start with di Mac, even if nobody log in, and e dey serve di model to your local network for port 8000.
- **Pairing and Night Shift from any client:** Linux, macOS and Windows clients fit pair with node and give am Night Shift tasks with only `ragon`, no need for `ragon-admin`.

### Before and After You Update Am

1. **To update:** use `ragon update` take update client or Windows node, or run di release installer again (`install.sh`, `install.ps1`).
2. **Mac node:** update am by running `install.sh --role node` again; `ragon update` for di Mac na only your own client e dey update.
3. **Windows node after light don cut:** some PC dey stay off when light come back. Turn on "restore on AC power loss" (or di same setting wey get another name) for di PC firmware, or press di power button one time; di node service go start by itself, even if nobody sign in.

### Security Matter

- **Dem don fix am: client for di network fit pass di first-account check.** Di model gate and di accounts service dey read request headers different way, so request from di network fit pass as local. 0.9.10 get dis wahala: update every node and client.

### Wahala Wey Dem Don Sabi

- **Windows node no get web search, voice, image search and di forge:** di node dey serve di model, jobs and Night Shift; dis four go come for 0.9.11. Client im own web search still dey work.
- **Windows node, dem go check am for 0.9.11:** di network audit (`ragon-admin audit egress`), image input and structured output, and im memory figures wey pass idle. One long Work turn for there take 191 s; time limit wey dem set for di node go come for 0.9.11.
- **Mac node: na only model serving.** E no dey run jobs, e no dey take pairing, model copy or Night Shift tasks, and e never get phone messengers, web search, voice, image search, forge or network audit; dem go come for 0.9.11, together with im memory figures. Use am only for network wey you trust: like di Mac engine for 0.9.10, e no dey check sign-in or API key for port 8000.
- **Windows idle memory (W2)** from 0.9.10 never change: engine wey dey idle for 32K context dey hold 1.1 to 1.5 GiB pass di target.
