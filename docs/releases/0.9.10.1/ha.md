## Ragon 0.9.10.1

**Ragon 0.9.10.1 ya ƙara nodi biyu: kwamfutar Windows 11 mai AMD Ryzen AI Max, da Mac mai Apple silicon (M5 Max, M5 Pro).** Dukansu suna ba da samfuri ɗaya da sauran nodi, kuma abokan ciniki a cibiyar sadarwarka suna samun su da kansu. Injinan su ne na 0.9.10, ba tare da canji ba.

### Abin da kake samu

- **Nodin Windows:** `install.ps1 -Role node` yana shigar da nodi a matsayin sabis na Windows wanda ke farawa tare da kwamfutar, ko da babu wanda ya shiga. Abokan ciniki suna samun sa a cibiyar sadarwa ta sirri, suna haɗawa da shi, suna gudanar da ayyuka a kansa kuma suna ba shi ayyukan Night Shift; nodin DGX Spark na iya kwafa samfurinsa zuwa gare shi (`node sync-model`, yana ci gaba ta hash bayan katsewa). Sabis ɗin yana dakatar da injin idan ƙwaƙwalwar kwamfutar ta yi ƙaranci, kuma yana sake kunna shi idan ƙwaƙwalwa ta dawo.
- **Nodin Mac mai Apple silicon:** `install.sh --role node` a kan macOS 27.2 ko sabo yana shigar da nodi a matsayin sabis na tsarin da ke farawa tare da Mac, ko da babu wanda ya shiga, kuma yana ba da samfurin ga cibiyar sadarwarka ta gida a tashar `8000`.
- **Haɗawa da Night Shift daga kowane abokin ciniki:** abokan ciniki na Linux, macOS da Windows suna haɗawa da nodi kuma suna ba shi ayyukan Night Shift da `ragon` kaɗai, ba tare da `ragon-admin` ba.

### Kafin da bayan sabuntawa

1. **Sabuntawa:** sabunta abokin ciniki ko nodin Windows da `ragon update`, ko sake gudanar da mai shigarwa na sakin (`install.sh`, `install.ps1`).
2. **Nodin Mac:** sabunta shi ta hanyar sake gudanar da `install.sh --role node`; `ragon update` a kan Mac yana sabunta abokin cinikinka kawai.
3. **Nodin Windows bayan ɗaukewar wuta:** wasu PC suna kasancewa a kashe idan wuta ta dawo. Kunna "restore on AC power loss" (dawowa bayan ɗaukewar wuta, ko saitin iri ɗaya da wani suna) a cikin firmware na PC, ko danna maɓallin kunnawa sau ɗaya; sabis ɗin nodin zai fara da kansa, ba tare da wani ya shiga ba.

### Tsaro

- **An gyara: abokin ciniki a cibiyar sadarwa zai iya wuce binciken asusun farko.** Ƙofar samfuri da sabis ɗin asusu suna karanta kawunan buƙatu daban-daban, don haka buƙata daga cibiyar sadarwa za ta iya wucewa kamar ta gida. 0.9.10 tana da wannan aibin: sabunta kowane nodi da kowane abokin ciniki.

### Matsalolin da aka sani

- **Nodin Windows ba tare da binciken yanar gizo, murya, binciken hotuna da forge ba:** nodin yana ba da samfuri, ayyuka da Night Shift; waɗannan huɗu suna zuwa a 0.9.11. Binciken yanar gizo na abokin ciniki da kansa yana ci gaba da aiki.
- **Nodin Windows, za a duba a 0.9.11:** binciken tsaron cibiyar sadarwa (`ragon-admin audit egress`), shigar da hotuna da fitarwa mai tsari, da alkaluman ƙwaƙwalwarsa fiye da lokacin hutu. Dogon zagayen Work a can ya ɗauki 191 s; iyakar lokaci da aka saita don nodin tana zuwa a 0.9.11.
- **Nodin Mac: ba da samfuri kawai.** Ba ya gudanar da ayyuka, ba ya karɓar haɗawa, kwafin samfuri ko ayyukan Night Shift, kuma har yanzu ba shi da manhajojin saƙo na waya, binciken yanar gizo, murya, binciken hotuna, forge ko binciken tsaron cibiyar sadarwa; waɗannan suna zuwa a 0.9.11, tare da alkaluman ƙwaƙwalwarsa. Yi amfani da shi a cibiyar sadarwa amintacciya kawai: kamar injin Mac na 0.9.10, ba ya duba shiga ko maɓallin API a tashar `8000`.
- **Ƙwaƙwalwar Windows a lokacin hutu (W2)** daga 0.9.10 ba ta canza ba: injin da ke hutawa a mahallin 32K yana riƙe da GiB 1.1 zuwa 1.5 fiye da abin da aka nufa.
