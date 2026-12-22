## Ragon 0.9.11

**Ragon 0.9.11 make you fit reach Ragon from more places and share am with more people:** company sign-in, two more messengers, sessions wey fit run for any of your nodes, and Ask for Admin wey go explain wetin di node dey do.

### Wetin You Go Get

- **Ask for Admin.** You fit ask question about your node for any language. Ask go explain am and link you to di page wey you go make di change. Dem don test am for English.
- **Company sign-in.** People fit sign in with your company own OpenID Connect provider. E dey off until di administrator don set am up.
- **One web page for all your nodes.** Di web page na di primary node wey dey serve am, and di secondary node go send your browser go am. Every browser go sign in with Ragon username and password.
- **More ways to reach Ragon from your phone:** KakaoTalk and WeChat, and Signal groups wey you go allow one by one. Dis services no be all of dem private; setup go tell you wetin each provider fit read.
- **Sessions for any node.** With more than one node, `ragon --remote` dey choose place wey session go run, and you fit see di sessions of all your nodes from one place.
- **More Macs fit be node.** M3 and M4 Macs wey get at least 48 GB don now accept; we expect say dem go answer slow pass M5, but nobody don prove or measure dat one yet.

### Before and After You Update Am

1. **To update:** update di client or node with `ragon update`, or run di release installer again (`install.sh`, `install.ps1`).
2. **Mac node:** to comot from 0.9.10.1 enter dis one, run `install.sh --role node` one more time.
3. **Web page:** put your Ragon username and password ready. If account no get yet, create am for di node with `ragon login`.

### Wahala Wey Dem Don Sabi

- **Use node only for home network wey you trust every device for am.** For Linux or Mac node, di usual address of di web page dey start with `http://`, so sign-in and di one wey you dey change your password, dem no dey encrypt for there. For device wey dey trust di certificate of di node, open di page with `https://` as instead. Di fix don plan for 0.9.12.
- **With several nodes, open di page of di primary node by your own hand.** When di secondary node don forward your browser go di primary, another device for your network fit answer for di primary place and show false sign-in page. Bookmark di `https://` address wey belong to di primary one and use dat one. Di fix don plan for 0.9.12.
- **Model server for another machine fit receive im key without encrypt.** If Ragon reach am through `http://`, image search and Night Shift dey send di key in readable form. Keep di model server for same computer, or use dis only for home network wey you trust. Di fix don plan for 0.9.12.
- **Di desktop app preview tab fit cause network traffic with `/airgapped on`.** Web page wey open for di tab fit still cause DNS and multicast traffic through WebRTC. 0.9.10.1 dey do di same. Make you close di preview tab while `/airgapped` dey on. Fix don plan for 0.9.12.
- **Sign out fit no hold while sign-in refresh still dey on im way.** Di refresh fit bring di session come back, so for computer wey people dey share, reload di page after you sign out and check say you don sign out. Di node too no dey check say di two part of one sign-in belong to di same account. Di two tins don dey like dat for 0.9.10.1. New for 0.9.11: copy of one browser old refresh token fit still dey work as long as dat browser session still dey. Di fix don plan for 0.9.12.
- **Signal need node wey get accounts.** For node wey no get accounts, Signal no fit set up; turn accounts on first. Di fix don plan for 0.9.12.
- **Mac node need Apple M3 chip or later.** E no fit start for M1 or M2. Support for M2 don plan for 0.9.12.
- **Windows and Mac nodes still dey do less pass DGX Spark node.** Dem no get web search, voice, image search or forge, and dem no dey accept images. Mac node also no dey take pairing, model copy or Night Shift tasks.
- **For Windows, if you uninstall after update, di install folder go remain.** If you don update Ragon with `ragon update`, `ragon uninstall` go leave one empty `.install.lock` file for dat folder; delete di folder by hand. 0.9.10.1 dey do di same.
- **`ragon desk undo` never dey work for Windows yet.** E no dey keep any snapshot there before Ragon change file, so make your own copy of important files first.
- **Ask only dey advise for 0.9.11.** E dey explain and link to di page wey you go make di change, and e fit be wrong. For di safety and quality check for di browser, e don pass 44 of 45 required questions; di oda one fail because of di test setup, and dem no see any unsafe action.
