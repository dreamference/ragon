## Ragon 0.9.11

**Ragon 0.9.11 make you fit reach Ragon from more places and share am with more people:** company sign-in, two more messengers, and Ask for Admin wey go explain wetin di node dey do.

### Wetin You Go Get

- **Ask for Admin.** You fit ask question about your node for any language. Ask go explain am and link you to di page wey you go make di change. Dem don test am for English.
- **Company sign-in.** People fit sign in to di desktop app and di terminal with your company own OpenID Connect provider. Di web page still need Ragon username and password. E dey off until di administrator don set am up.
- **One web page for all your nodes.** Di web page na di primary node wey dey serve am, and di secondary node go send your browser go am. Every browser go sign in with Ragon username and password.
- **More ways to reach Ragon from your phone:** KakaoTalk and WeChat, and Signal groups wey you go allow one by one. Dis services no be all of dem private; setup go tell you wetin each provider fit read.

### Before and After You Update Am

1. **To update:** update di client or node with `ragon update`, or run di release installer again (`install.sh`, `install.ps1`).
2. **Mac node:** to comot from 0.9.10.1 enter dis one, run `install.sh --role node` one more time.
3. **Web page:** put your Ragon username and password ready. If account no get yet, create am for di node with `ragon login`.
4. **Safer defaults:** dem don make sandbox and hook settings strong pass before.

### Wahala Wey Dem Don Sabi

- **Use node only for home network wey you trust every device for am.** For Linux or Mac node, di usual address of di web page dey start with `http://`, so sign-in and di one wey you dey change your password, dem no dey encrypt for there. For device wey dey trust di certificate of di node, open di page with `https://` as instead. Di fix don plan for 0.9.12.
- **With several nodes, open di page of di primary node by your own hand.** When di secondary node don forward your browser go di primary, another device for your network fit answer for di primary place and show false sign-in page. Bookmark di `https://` address wey belong to di primary one and use dat one. Di fix don plan for 0.9.12.
- **Model server for another machine fit receive im key without encrypt.** If Ragon reach am through `http://`, image search and Night Shift dey send di key in readable form. Keep di model server for same computer, or use dis only for home network wey you trust. Di fix don plan for 0.9.12.
- **Di desktop app preview tab fit cause network traffic with `/airgapped on`.** Web page wey open for di tab fit still cause DNS and multicast traffic through WebRTC. 0.9.10.1 dey do di same. Make you close di preview tab while `/airgapped` dey on. Fix don plan for 0.9.12.
- **When air gap dey on, name di node wey you wan use.** Use `ragon node use <name or address>`. If you no name any node, di client go still find one for your local network and send your prompt go one node wey e find. E no dey search outside your local network. Di same search dey for 0.9.10.1.
- **Sign out fit no hold while sign-in refresh still dey on im way.** Di refresh fit bring di session come back, so for computer wey people dey share, reload di page after you sign out and check say you don sign out. Di node too no dey check say di two part of one sign-in belong to di same account. Di two tins don dey like dat for 0.9.10.1. New for 0.9.11: copy of one browser old refresh token fit still dey work as long as dat browser session still dey. Di fix don plan for 0.9.12.
- **Di web page no dey open with company sign-in yet.** After di company sign-in, e dey ask for Ragon username and password. Person wey get only company account fit use di desktop app or di terminal. Dem plan fix for 0.9.12.
- **Admin for di desktop app no dey open for account wey dey sign in with company sign-in.** Open Admin for di web page instead, with di Ragon username and password wey dem set for dat account. Dem plan fix for 0.9.12.
- **Di desktop app no dey show Admin button for node wey no get accounts.** Dem plan fix for 0.9.12.
- **Signal need node wey get accounts.** For node wey no get accounts, Signal no fit set up; turn accounts on first. Di fix don plan for 0.9.12.
- **Mac node need Apple M5 chip or later.** E no fit start for M1, M2 or M4, and nobody don measure M3. M4 and older Macs dey work as client. M4 and M3 Macs go return as node for 0.9.12. Support for M2 don plan for 0.9.12.
- **For Mac node, long prompt fit get wrong first word.** We see am for one prompt wey get about 32,000 tokens, as di Neural Engine dey help read di prompt; nobody don measure how often e dey happen yet. 0.9.10.1 get di same engine. Di fix don plan for 0.9.12.
- **For Mac node, short answer fit carry one `</think>` wey no suppose dey there, and den repeat itself.** We see am for one test with one short question; di answer itself correct every time. 0.9.10.1 dey do di same.
- **Windows and Mac nodes still dey do less pass DGX Spark node.** Dem no get web search, voice, image search or forge, and dem no dey accept images. Mac node also no dey take pairing, model copy or Night Shift tasks.
- **Mac node no dey take cloud tasks.** Task wey `ragon cloud` put for Mac node go end as failed. Run cloud tasks for Linux node.
- **Scheduled automations dey run for Linux only for dis release.** For Mac and Windows, di desktop app go save automation, but e no dey run. Dem plan fix for 0.9.12.
- **When di connection to di node go silent as answer dey come, di client fit dey wait without end.** For our tests for macOS and Windows, e still dey wait when we stop am after 10 minutes. Stop am and resume di session. If di connection lost right for di start, e fit be sey no session dey to resume; make you ask again den. 0.9.10.1 dey do di same.
- **For Windows, commands and file changes dey take longer.** Ragon now dey start PowerShell before and after each command, after each file change and when answer don finish. For one test PC where PowerShell dey start slow, each start take about 1.8 seconds. Di fix don plan for 0.9.12.
- **For Windows, if you uninstall after update, di install folder go remain.** If you don update Ragon with `ragon update`, `ragon uninstall` go leave one empty `.install.lock` file for dat folder; delete di folder by hand. 0.9.10.1 dey do di same.
- **`ragon desk undo` never dey work for Windows yet.** E no dey keep any snapshot there before Ragon change file, so make your own copy of important files first.
- **Ask only dey advise for 0.9.11.** E dey explain and link to di page wey you go make di change, and e fit be wrong. For di safety and quality check for di browser, e don pass 44 of 45 required questions; di oda one fail because of di test setup, and dem no see any unsafe action.
