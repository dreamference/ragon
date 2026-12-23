## Ragon 0.9.11

**Ragon 0.9.11 yana ba ka damar isa ga Ragon daga wurare da yawa kuma ka raba shi da mutane da yawa:** shiga ta asusun kamfani, ƙarin manhajojin saƙo biyu, da Ask a cikin Admin don bayyana abin da nodi ke yi.

### Abin da kake samu

- **Ask a cikin Admin.** Yi tambaya game da nodinka a kowane harshe. Ask yana yin bayani kuma yana ba da hanyar haɗi zuwa shafin da kake yin canjin. An gwada shi da Turanci.
- **Shiga ta asusun kamfani.** Mutane za su iya shiga cikin manhajar desktop da terminal da mai ba da OpenID Connect na kamfaninku. Shafin yanar gizo har yanzu yana buƙatar sunan mai amfani da kalmar sirri na Ragon. Yana a kashe har sai mai gudanarwa ya saita shi.
- **Shafin yanar gizo ɗaya don duk nodinka.** Nodin farko ne ke ba da shafin yanar gizon, kuma nodi na biyu yana tura burauzarka zuwa can. Kowace burauza tana shiga da sunan mai amfani da kalmar sirri na Ragon.
- **Ƙarin hanyoyin isa ga Ragon daga wayarka:** KakaoTalk da WeChat, da ƙungiyoyin Signal da kake ba da izini ɗaya bayan ɗaya. Ba duka waɗannan sabis ɗin ne na sirri ba; saitin yana gaya maka abin da kowane mai ba da sabis zai iya karantawa.

### Kafin da bayan sabuntawa

1. **Sabuntawa:** sabunta abokin ciniki ko nodi da `ragon update`, ko sake gudanar da mai shigarwa na sakin (`install.sh`, `install.ps1`).
2. **Nodin Mac:** don matsawa daga 0.9.10.1, sake gudanar da `install.sh --role node`.
3. **Shafin yanar gizo:** shirya sunan mai amfani da kalmar sirri na Ragon. Idan babu asusu tukuna, ƙirƙire shi a kan nodin da `ragon login`.
4. **Saitunan asali mafi tsaro:** an ƙarfafa saitunan sandbox da hook.

### Matsalolin da aka sani

- **Yi amfani da nodi kawai a cibiyar sadarwa ta gida inda ka amince da kowace na'ura.** A kan nodin Linux ko Mac, adireshin da aka saba amfani da shi na shafin yanar gizon yana farawa da `http://`, don haka shiga da canza kalmar sirrinka ba a ɓoye suke (encryption) a can ba. A kan na'urar da ta amince da takardar shaidar nodin, buɗe shafin da `https://` maimakon haka. An shirya gyara a 0.9.12.
- **Idan akwai nodi da yawa, buɗe shafin nodin farko da kanka.** Lokacin da nodi na biyu ya tura burauzarka zuwa nodin farko, wata na'ura a cibiyar sadarwarka za ta iya amsawa a madadin nodin farko ta nuna shafin shiga na ƙarya. Adana adireshin `https://` na nodin farko da kansa a alamar shafi, kuma ka yi amfani da shi. An shirya gyara a 0.9.12.
- **Sabar samfuri a kan wata na'ura za ta iya karɓar mabuɗinta ba tare da ɓoyewa (encryption) ba.** Idan Ragon yana isa gare ta ta `http://`, binciken hotuna da Night Shift suna aika mabuɗin a siffar da za a iya karantawa. Ajiye sabar samfurin a kwamfuta ɗaya, ko ka yi amfani da wannan kawai a cibiyar sadarwa ta gida da ka amince da ita. An shirya gyara a 0.9.12.
- **Shafin samfoti na manhajar desktop yana iya haifar da zirga-zirgar hanyar sadarwa tare da `/airgapped on`.** Shafin yanar gizo da aka buɗe a wannan shafi har yanzu yana iya haifar da zirga-zirgar DNS da multicast ta hanyar WebRTC. Haka ma yake a 0.9.10.1. Ka bar shafin samfoti a rufe yayin da `/airgapped` ke kunne. An shirya gyara a 0.9.12.
- **Idan air gap yana kunne, ka ayyana nodinka.** Yi amfani da `ragon node use <name or address>`. Idan ba a ayyana wani nodi ba, abokin ciniki zai ci gaba da neman ɗaya a kan hanyar sadarwarka ta gida kuma ya aika tambayarka zuwa nodin da ya samu. Ba ya nema a wajen hanyar sadarwarka ta gida. Irin wannan neman yana cikin 0.9.10.1.
- **Fita daga asusu na iya kasa ɗorewa idan sabunta shiga yana kan hanya har yanzu.** Sabuntawar za ta iya dawo da zaman, don haka a kwamfutar da ake rabawa, sake loda shafin bayan ka fita, kuma ka tabbata cewa ka fita. Nodin kuma ba ya bincika cewa sassa biyu na shiga na asusu ɗaya ne. Dukkan waɗannan biyun haka suke tun a 0.9.10.1. Sabo a 0.9.11: kwafin tsohuwar alamar sabuntawa (refresh token) ta burauza zai iya ci gaba da aiki muddin zaman burauzar yana nan. An shirya gyara a 0.9.12.
- **Shafin yanar gizo ba ya buɗewa da shiga ta asusun kamfani tukuna.** Bayan shiga ta asusun kamfani, yana neman sunan mai amfani da kalmar sirri na Ragon. Wanda yake da asusun kamfani kawai zai iya amfani da manhajar desktop ko terminal. An shirya gyara a 0.9.12.
- **Admin a cikin manhajar desktop ba ya buɗewa ga asusun da ke shiga ta asusun kamfani.** A maimakon haka, buɗe Admin a shafin yanar gizo, da sunan mai amfani da kalmar sirri na Ragon da aka saita don wannan asusun. An shirya gyara a 0.9.12.
- **Manhajar desktop ba ta nuna maɓallin Admin a kan nodi maras asusu.** An shirya gyara a 0.9.12.
- **Signal yana buƙatar nodi mai asusu.** A kan nodi maras asusu, ba za a iya saita Signal ba; fara kunna asusu. An shirya gyara a 0.9.12.
- **Nodin Mac yana buƙatar guntun Apple M5 ko na gaba da shi.** Ba ya farawa a kan M1, M2 ko M4, kuma ba a auna M3 ba. Mac masu M4 da na baya da shi suna aiki a matsayin abokan ciniki. Mac masu M4 da M3 za su dawo a matsayin nodi a 0.9.12. An shirya tallafin M2 a 0.9.12.
- **A kan nodin Mac, dogon prompt yana iya samun kalmar farko mara daidai.** Mun ga haka a kan prompt guda ɗaya mai kusan token 32,000, yayin da Neural Engine ke taimakawa wajen karanta prompt ɗin; ba a auna sau nawa hakan ke faruwa ba tukuna. 0.9.10.1 yana da injin iri ɗaya. An shirya gyara a 0.9.12.
- **A kan nodin Mac, gajeriyar amsa za ta iya ƙunsar `</think>` da bai kamata ya kasance ba, sannan ta maimaita kanta.** Mun ga haka a wani gwaji da gajeriyar tambaya guda ɗaya; amsar kanta daidai take a kowane lokaci. Haka ma yake a 0.9.10.1.
- **Nodin Windows da na Mac har yanzu suna yin ƙasa da abin da nodin DGX Spark ke yi.** Ba su da binciken yanar gizo, murya, binciken hotuna ko forge, kuma ba sa karɓar hotuna. Nodin Mac kuma ba ya karɓar haɗawa, kwafin samfuri ko ayyukan Night Shift.
- **Nodin Mac ba ya karɓar ayyukan cloud.** Aikin da `ragon cloud` ya sanya a kan nodin Mac yana ƙarewa a matsayin wanda ya gaza. Gudanar da ayyukan cloud a kan nodin Linux.
- **Ayyukan atomatik da aka tsara suna aiki a Linux kawai a wannan sakin.** A Mac da Windows, manhajar desktop tana ajiye aikin atomatik, amma ba ya gudana. An shirya gyara a 0.9.12.
- **Idan haɗin da nodi ya yi shiru yayin amsa, abokin ciniki zai iya ci gaba da jira ba tare da ƙarewa ba.** A gwaje-gwajenmu a kan macOS da Windows, har yanzu yana jira lokacin da muka tsayar da shi bayan minti 10. Tsayar da shi ka ci gaba da zaman. Idan haɗin ya katse tun daga farko, wataƙila babu zaman da za a ci gaba da shi; a wannan yanayin, ka sake tambaya. Haka ma yake a 0.9.10.1.
- **A Windows, umarni da canje-canjen fayil suna ɗaukar lokaci mai tsawo.** Yanzu Ragon yana kunna PowerShell kafin da bayan kowane umarni, bayan kowane canjin fayil, da kuma a ƙarshen amsa. A wani PC na gwaji da PowerShell ke farawa a hankali, kowane farawa ya ɗauki kimanin daƙiƙa 1.8. An shirya gyara a 0.9.12.
- **A Windows, cirewa bayan sabuntawa yana barin babban fayil ɗin shigarwa.** Idan an sabunta Ragon da `ragon update`, `ragon uninstall` yana barin fayil `.install.lock` mara komai a cikin wannan babban fayil; goge babban fayil ɗin da hannu. Haka ma yake a 0.9.10.1.
- **`ragon desk undo` bai fara aiki a Windows ba tukuna.** Ba a adana hoton yanayi a can kafin Ragon ya canja fayil, don haka ka fara yin kwafin muhimman fayiloli da kanka.
- **A 0.9.11, Ask shawara kawai yake bayarwa.** Yana yin bayani kuma yana ba da hanyar haɗi zuwa shafin da kake yin canji, kuma yana iya yin kuskure. A binciken tsaro da inganci a cikin burauza ya ci tambayoyi 44 daga cikin 45 da ake buƙata; ɗayan ya gaza saboda saitin gwajin, kuma ba a ga wani aiki mara tsaro ba.
