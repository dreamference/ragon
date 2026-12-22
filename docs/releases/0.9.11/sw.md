## Ragon 0.9.11

**Ragon 0.9.11 inakuwezesha kufikia Ragon kutoka maeneo mengi zaidi na kuishiriki na watu wengi zaidi:** kuingia kupitia kampuni, programu mbili zaidi za ujumbe, vipindi vinavyoendeshwa kwenye node yako yoyote, na Ask ndani ya Admin ya kueleza node inafanya nini.

### Unachopata

- **Ask ndani ya Admin.** Uliza swali kuhusu node yako kwa lugha yoyote. Ask inaeleza na kutoa kiungo cha ukurasa ambapo unafanya mabadiliko. Ilijaribiwa kwa Kiingereza.
- **Kuingia kupitia kampuni.** Watu wanaweza kuingia kwa mtoa huduma wa OpenID Connect wa kampuni yako yenyewe. Kimezimwa mpaka msimamizi akiweke.
- **Ukurasa mmoja wa wavuti kwa node zako zote.** Ukurasa wa wavuti unahudumiwa na node kuu, na node ya pili inapeleka kivinjari chako huko. Kila kivinjari kinaingia kwa jina la mtumiaji na nenosiri la Ragon.
- **Njia nyingi zaidi za kufikia Ragon kutoka simu yako:** KakaoTalk na WeChat, na vikundi vya Signal unavyoruhusu kimoja kimoja. Si huduma zote hizi zilizo za faragha; usanidi unakuambia kile kila mtoa huduma anaweza kusoma.
- **Vipindi kwenye node yoyote.** Ukiwa na zaidi ya node moja, `ragon --remote` inachagua mahali kipindi kinapoendeshwa, na unaweza kuona vipindi vya node zako zote kutoka mahali pamoja.
- **Mac nyingi zaidi zinaweza kuwa node.** Mac za M3 na M4 zenye angalau 48 GB sasa zinakubaliwa; zinatarajiwa kujibu polepole zaidi kuliko M5, jambo ambalo bado halijathibitishwa wala kupimwa.

### Kabla na baada ya kusasisha

1. **Kusasisha:** sasisha mteja au node kwa `ragon update`, au endesha tena kisakinishi cha toleo (`install.sh`, `install.ps1`).
2. **Node ya Mac:** ili kuhama kutoka 0.9.10.1, endesha tena `install.sh --role node`.
3. **Ukurasa wa wavuti:** weka tayari jina lako la mtumiaji na nenosiri la Ragon. Kama bado hakuna akaunti, iunde kwenye node kwa `ragon login`.

### Masuala yanayojulikana

- **Tumia node tu kwenye mtandao wa nyumbani ambapo unaamini kila kifaa.** Kwenye node ya Linux au Mac, anwani ya kawaida ya ukurasa wa wavuti inaanza na `http://`, kwa hivyo kuingia na kubadilisha nenosiri lako havisimbwi kwa njia fiche huko. Kwenye kifaa kinachoamini cheti cha node, badala yake fungua ukurasa kwa `https://`. Marekebisho yamepangwa kwa 0.9.12.
- **Ukiwa na node kadhaa, fungua wewe mwenyewe ukurasa wa node kuu.** Node ya pili inapopeleka kivinjari chako kwa node kuu, kifaa kingine kwenye mtandao wako kinaweza kujibu badala ya node kuu na kuonyesha ukurasa wa uongo wa kuingia. Hifadhi alamisho ya anwani ya `https://` ya node kuu yenyewe na uitumie hiyo. Marekebisho yamepangwa kwa 0.9.12.
- **Seva ya modeli kwenye kompyuta nyingine inaweza kupokea ufunguo wake bila kusimbwa.** Ikiwa Ragon inaifikia kupitia `http://`, utafutaji wa picha na Night Shift hutuma ufunguo kwa namna inayosomeka. Weka seva ya modeli kwenye kompyuta hiyo hiyo, au tumia hili tu kwenye mtandao wa nyumbani unaouamini. Marekebisho yamepangwa kwa 0.9.12.
- **Kichupo cha onyesho la awali cha programu ya kompyuta kinaweza kusababisha mawasiliano ya mtandao ukiwa na `/airgapped on`.** Ukurasa wa wavuti uliofunguliwa kwenye kichupo hicho bado unaweza kusababisha mawasiliano ya DNS na multicast kupitia WebRTC. 0.9.10.1 hufanya vivyo hivyo. Acha kichupo cha onyesho la awali kikiwa kimefungwa wakati `/airgapped` imewashwa. Marekebisho yamepangwa kwa 0.9.12.
- **Huenda kutoka kwenye akaunti kusidumu wakati usasishaji wa kuingia bado uko njiani.** Usasishaji huo unaweza kurudisha kipindi, kwa hivyo kwenye kompyuta inayotumiwa na wengi, pakia ukurasa upya baada ya kutoka na uhakikishe kwamba umetoka. Node pia haikagui kwamba sehemu mbili za kuingia ni za akaunti moja. Mambo haya mawili yalikuwa hivyo tayari katika 0.9.10.1. Jipya katika 0.9.11: nakala ya tokeni ya zamani ya usasishaji ya kivinjari inaweza kuendelea kufanya kazi muda wote kipindi cha kivinjari hicho kinapoendelea. Marekebisho yamepangwa kwa 0.9.12.
- **Signal inahitaji node yenye akaunti.** Kwenye node isiyo na akaunti, Signal haiwezi kusanidiwa; washa akaunti kwanza. Marekebisho yamepangwa kwa 0.9.12.
- **Node ya Mac inahitaji chip ya Apple M3 au mpya zaidi.** Haiwaki kwenye M1 au M2. Uwezo wa kutumia M2 umepangwa kwa 0.9.12.
- **Node za Windows na Mac bado zinafanya machache kuliko node ya DGX Spark.** Hazina utafutaji wa wavuti, sauti, utafutaji wa picha wala forge, na hazipokei picha. Node ya Mac pia haipokei kuoanisha, kunakili modeli wala kazi za Night Shift.
- **Kwenye Windows, kusanidua baada ya kusasisha huacha folda ya usakinishaji.** Ikiwa Ragon ilisasishwa kwa `ragon update`, `ragon uninstall` huacha faili tupu ya `.install.lock` kwenye folda hiyo; futa folda hiyo kwa mkono. 0.9.10.1 hufanya vivyo hivyo.
- **`ragon desk undo` bado haifanyi kazi kwenye Windows.** Huko hakuna picha ya hali inayohifadhiwa kabla Ragon haijabadilisha faili, kwa hivyo kwanza tengeneza nakala yako ya faili muhimu.
- **Katika 0.9.11, Ask inashauri tu.** Inaeleza na kutoa kiungo cha ukurasa ambapo unafanya mabadiliko, na inaweza kukosea. Katika ukaguzi wa usalama na ubora kwenye kivinjari ilipita maswali 44 kati ya 45 yanayohitajika; lile lingine lilishindikana kwa sababu ya usanidi wa jaribio, na hakuna kitendo kisicho salama kilichoonekana.
