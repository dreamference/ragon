## Ragon 0.9.11

**Ragon 0.9.11 inakuwezesha kufikia Ragon kutoka maeneo mengi zaidi na kuishiriki na watu wengi zaidi:** kuingia kupitia kampuni, programu mbili zaidi za ujumbe, na Ask ndani ya Admin ya kueleza node inafanya nini.

### Unachopata

- **Ask ndani ya Admin.** Uliza swali kuhusu node yako kwa lugha yoyote. Ask inaeleza na kutoa kiungo cha ukurasa ambapo unafanya mabadiliko. Ilijaribiwa kwa Kiingereza.
- **Kuingia kupitia kampuni.** Watu wanaweza kuingia kwenye programu ya kompyuta na terminali kwa mtoa huduma wa OpenID Connect wa kampuni yako yenyewe. Ukurasa wa wavuti bado unahitaji jina la mtumiaji na nenosiri la Ragon. Kimezimwa mpaka msimamizi akiweke.
- **Ukurasa mmoja wa wavuti kwa node zako zote.** Ukurasa wa wavuti unahudumiwa na node kuu, na node ya pili inapeleka kivinjari chako huko. Kila kivinjari kinaingia kwa jina la mtumiaji na nenosiri la Ragon.
- **Njia nyingi zaidi za kufikia Ragon kutoka simu yako:** KakaoTalk na WeChat, na vikundi vya Signal unavyoruhusu kimoja kimoja. Si huduma zote hizi zilizo za faragha; usanidi unakuambia kile kila mtoa huduma anaweza kusoma.

### Kabla na baada ya kusasisha

1. **Kusasisha:** sasisha mteja au node kwa `ragon update`, au endesha tena kisakinishi cha toleo (`install.sh`, `install.ps1`).
2. **Node ya Mac:** ili kuhama kutoka 0.9.10.1, endesha tena `install.sh --role node`.
3. **Ukurasa wa wavuti:** weka tayari jina lako la mtumiaji na nenosiri la Ragon. Kama bado hakuna akaunti, iunde kwenye node kwa `ragon login`.
4. **Mipangilio-msingi salama zaidi:** mipangilio ya sandbox na hook imeimarishwa.

### Masuala yanayojulikana

- **Tumia node tu kwenye mtandao wa nyumbani ambapo unaamini kila kifaa.** Kwenye node ya Linux au Mac, anwani ya kawaida ya ukurasa wa wavuti inaanza na `http://`, kwa hivyo kuingia na kubadilisha nenosiri lako havisimbwi kwa njia fiche huko. Kwenye kifaa kinachoamini cheti cha node, badala yake fungua ukurasa kwa `https://`. Marekebisho yamepangwa kwa 0.9.12.
- **Ukiwa na node kadhaa, fungua wewe mwenyewe ukurasa wa node kuu.** Node ya pili inapopeleka kivinjari chako kwa node kuu, kifaa kingine kwenye mtandao wako kinaweza kujibu badala ya node kuu na kuonyesha ukurasa wa uongo wa kuingia. Hifadhi alamisho ya anwani ya `https://` ya node kuu yenyewe na uitumie hiyo. Marekebisho yamepangwa kwa 0.9.12.
- **Seva ya modeli kwenye kompyuta nyingine inaweza kupokea ufunguo wake bila kusimbwa.** Ikiwa Ragon inaifikia kupitia `http://`, utafutaji wa picha na Night Shift hutuma ufunguo kwa namna inayosomeka. Weka seva ya modeli kwenye kompyuta hiyo hiyo, au tumia hili tu kwenye mtandao wa nyumbani unaouamini. Marekebisho yamepangwa kwa 0.9.12.
- **Kichupo cha onyesho la awali cha programu ya kompyuta kinaweza kusababisha mawasiliano ya mtandao ukiwa na `/airgapped on`.** Ukurasa wa wavuti uliofunguliwa kwenye kichupo hicho bado unaweza kusababisha mawasiliano ya DNS na multicast kupitia WebRTC. 0.9.10.1 hufanya vivyo hivyo. Acha kichupo cha onyesho la awali kikiwa kimefungwa wakati `/airgapped` imewashwa. Marekebisho yamepangwa kwa 0.9.12.
- **Air gap ikiwa imewashwa, taja node utakayotumia.** Tumia `ragon node use <name or address>`. Ikiwa hakuna node iliyotajwa, programu bado inatafuta moja kwenye mtandao wako wa ndani na kutuma ombi lako kwa node inayoipata. Haitafuti nje ya mtandao wako wa ndani. Utafutaji huo huo upo katika 0.9.10.1.
- **Huenda kutoka kwenye akaunti kusidumu wakati usasishaji wa kuingia bado uko njiani.** Usasishaji huo unaweza kurudisha kipindi, kwa hivyo kwenye kompyuta inayotumiwa na wengi, pakia ukurasa upya baada ya kutoka na uhakikishe kwamba umetoka. Node pia haikagui kwamba sehemu mbili za kuingia ni za akaunti moja. Mambo haya mawili yalikuwa hivyo tayari katika 0.9.10.1. Jipya katika 0.9.11: nakala ya tokeni ya zamani ya usasishaji ya kivinjari inaweza kuendelea kufanya kazi muda wote kipindi cha kivinjari hicho kinapoendelea. Marekebisho yamepangwa kwa 0.9.12.
- **Ukurasa wa wavuti bado haufunguki kwa kuingia kupitia kampuni.** Baada ya kuingia kupitia kampuni, unaomba jina la mtumiaji na nenosiri la Ragon. Mtu aliye na akaunti ya kampuni pekee anaweza kutumia programu ya kompyuta au terminali. Marekebisho yamepangwa kwa 0.9.12.
- **Admin kwenye programu ya kompyuta haifunguki kwa akaunti inayoingia kupitia kampuni.** Badala yake, fungua Admin kwenye ukurasa wa wavuti kwa jina la mtumiaji na nenosiri la Ragon yaliyowekwa kwa akaunti hiyo. Marekebisho yamepangwa kwa 0.9.12.
- **Programu ya kompyuta haionyeshi kitufe cha Admin kwenye node isiyo na akaunti.** Marekebisho yamepangwa kwa 0.9.12.
- **Signal inahitaji node yenye akaunti.** Kwenye node isiyo na akaunti, Signal haiwezi kusanidiwa; washa akaunti kwanza. Marekebisho yamepangwa kwa 0.9.12.
- **Node ya Mac inahitaji chip ya Apple M5 au mpya zaidi.** Haiwaki kwenye M1, M2 au M4, na M3 haijapimwa. Mac za M4 na za zamani zaidi hufanya kazi kama wateja. Mac za M4 na M3 zitarejea kama node katika 0.9.12. Uwezo wa kutumia M2 umepangwa kwa 0.9.12.
- **Kwenye node ya Mac, prompt ndefu inaweza kupata neno la kwanza lisilo sahihi.** Tuliona hili kwenye prompt moja ya takriban tokeni 32,000, Neural Engine ikisaidia kusoma prompt; bado haijapimwa hutokea mara ngapi. 0.9.10.1 ina injini ileile. Marekebisho yamepangwa kwa 0.9.12.
- **Kwenye node ya Mac, jibu fupi linaweza kuwa na `</think>` isiyotakiwa kisha likajirudia.** Tuliona hili kwenye jaribio lenye swali moja fupi; jibu lenyewe lilikuwa sahihi kila mara. 0.9.10.1 hufanya vivyo hivyo.
- **Node za Windows na Mac bado zinafanya machache kuliko node ya DGX Spark.** Hazina utafutaji wa wavuti, sauti, utafutaji wa picha wala forge, na hazipokei picha. Node ya Mac pia haipokei kuoanisha, kunakili modeli wala kazi za Night Shift.
- **Node ya Mac haipokei kazi za wingu.** Kazi ambayo `ragon cloud` inaiweka kwenye node ya Mac huisha kama iliyoshindikana. Endesha kazi za wingu kwenye node ya Linux.
- **Otomesheni zilizopangwa zinaendeshwa kwenye Linux pekee katika toleo hili.** Kwenye Mac na Windows, programu ya kompyuta inahifadhi otomesheni, lakini haiiendeshi. Marekebisho yamepangwa kwa 0.9.12.
- **Muunganisho wa node unapokuwa kimya wakati wa jibu, mteja anaweza kuendelea kusubiri bila mwisho.** Katika majaribio yetu kwenye macOS na Windows, alikuwa bado anasubiri tulipomsimamisha baada ya dakika 10. Msimamishe na uendeleze kipindi. Ikiwa muunganisho ulipotea mwanzoni kabisa, huenda hakuna kipindi cha kuendeleza; katika hali hiyo, uliza tena. 0.9.10.1 hufanya vivyo hivyo.
- **Kwenye Windows, amri na mabadiliko ya faili huchukua muda mrefu zaidi.** Ragon sasa huanzisha PowerShell kabla na baada ya kila amri, baada ya kila badiliko la faili na mwishoni mwa jibu. Kwenye kompyuta moja ya majaribio ambayo PowerShell huanza polepole, kila uanzishaji ulichukua takriban sekunde 1.8. Marekebisho yamepangwa kwa 0.9.12.
- **Kwenye Windows, kusanidua baada ya kusasisha huacha folda ya usakinishaji.** Ikiwa Ragon ilisasishwa kwa `ragon update`, `ragon uninstall` huacha faili tupu ya `.install.lock` kwenye folda hiyo; futa folda hiyo kwa mkono. 0.9.10.1 hufanya vivyo hivyo.
- **`ragon desk undo` bado haifanyi kazi kwenye Windows.** Huko hakuna picha ya hali inayohifadhiwa kabla Ragon haijabadilisha faili, kwa hivyo kwanza tengeneza nakala yako ya faili muhimu.
- **Katika 0.9.11, Ask inashauri tu.** Inaeleza na kutoa kiungo cha ukurasa ambapo unafanya mabadiliko, na inaweza kukosea. Katika ukaguzi wa usalama na ubora kwenye kivinjari ilipita maswali 44 kati ya 45 yanayohitajika; lile lingine lilishindikana kwa sababu ya usanidi wa jaribio, na hakuna kitendo kisicho salama kilichoonekana.
