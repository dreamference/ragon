## Ragon 0.9.12

**Ragon 0.9.12 inasasisha utenganishaji wa kivinjari kwenye node na ripoti za simu za kazi zilizoratibiwa.**

### Unachopata

- **Ukitoka kwenye ukurasa wa wavuti, unabaki umetoka.** Katika 0.9.11, usasishaji wa kuingia ambao bado ulikuwa njiani ungeweza kurudisha kipindi. Mipaka mingine ya usasishaji wa kuingia ya 0.9.11 pia imerekebishwa: nakala ya zamani ya tokeni ya kusasisha ya kivinjari huacha kufanya kazi takriban sekunde 30 baada ya kubadilishwa, na usasishaji unaojibu kwa akaunti nyingine humaliza kipindi. Huduma ya akaunti ikikatika kwa muda mfupi wakati ukurasa unasasisha kuingia kwako, hutolewi.

### Kabla na baada ya kusasisha

- **Mashine ya Linux uliyoongeza kwa `ragon-admin node add` sasa inajibu node yake kuu na yenyewe tu.** Awali, bado ilimjibu kila mtu kwenye mtandao wako. Ukurasa wake wa wavuti, programu ya kompyuta na `ragon` vinaendelea kufanya kazi kwenye mashine yenyewe. Ikiwa uliiongeza kwa 0.9.11 au toleo la awali, endesha `ragon-admin node add` tena kwenye node kuu mara mashine zote mbili zikiwa na toleo hili.
- **Kivinjari chako binafsi hakiguswi kwenye node.** Hata unapofanya kazi moja kwa moja kwenye node yenye skrini, vipindi vya kivinjari kwenye mashine yenye faili ya `node-id` sasa hutumia kivinjari safi cha Ragon kila wakati badala ya kujiunganisha na kivinjari chako.
- **Matokeo ya kazi zilizoratibiwa huenda kwenye simu iliyounganishwa pale tu unapowasha kwa kazi hiyo.** Ripoti za simu za otomatiki sasa zimezimwa kwa chaguo-msingi baada ya kusasisha; ongeza `bridge = true` juu kabisa ya `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` huonyesha id) kwa kila kazi inayopaswa kutuma matokeo kwenye simu yako.

### Masuala yanayojulikana

- **Advisor kwenye DGX Spark mbili husoma maswali marefu polepole.** Sasa huhifadhi uzito wake kwa biti 8, jambo linaloandika haraka zaidi lakini husoma swali takriban mara 1.8 polepole zaidi kuliko biti 16: sekunde 206 dhidi ya sekunde 116 kwa tokeni 40,000 (DGX Spark mbili, wastani wa kati wa maswali kumi; [namba zote](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Toleo linalofuata litarekebisha hili. Ikiwa mara nyingi unauliza maswali marefu, weka `advisor_8bit_weights = false` chini ya `[features]` katika usanidi wa Dreamference kwenye mashine zote mbili na uendeshe `ragon-admin advisor setup` tena kwenye zote mbili.
- **Hakuna programu mpya ya kompyuta kwa Windows on Arm.** Toleo hili halina programu ya kompyuta kwa kompyuta za Windows zenye kichakataji cha Arm; programu uliyo nayo tayari inabaki kama ilivyo, bila kubadilishwa wala kuondolewa. Programu ya terminal ya `ragon` imejumuishwa kwa kompyuta hizi.
