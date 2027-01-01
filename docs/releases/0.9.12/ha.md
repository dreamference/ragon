## Ragon 0.9.12

**Ragon 0.9.12 yana sabunta keɓewar burauza a nodi da rahotannin waya na ayyukan da aka tsara.**

### Abin da kake samu

- **Idan ka fita daga shafin yanar gizo, za ka ci gaba da kasancewa a fice.** A 0.9.11, sabunta shiga da har yanzu yake kan hanya zai iya dawo da zaman. An kuma gyara sauran iyakokin sabunta shiga na 0.9.11: tsohon kwafin tokin sabuntawa na burauza yana daina aiki kimanin daƙiƙa 30 bayan an maye gurbinsa, kuma sabuntawar da ta amsa wa wani asusu daban tana kawo ƙarshen zaman. Idan sabis na asusu ya tsaya na ɗan lokaci yayin da shafin yake sabunta shigarka, ba zai fitar da kai ba.

### Kafin da bayan sabuntawa

- **Injin Linux da ka ƙara da `ragon-admin node add` yanzu yana amsa wa nodin farkonsa da kansa kawai.** A da, har yanzu yana amsa wa kowa a hanyar sadarwarka. Shafinsa na yanar gizo, manhajar desktop da `ragon` suna ci gaba da aiki a kan injin kansa. Idan ka ƙara shi da 0.9.11 ko sigar da ta gabata, sake gudanar da `ragon-admin node add` a nodin farko da zarar injinan biyu suna da wannan sigar.
- **Ba a taɓa burauzarka ta kanka a kan nodi.** Ko da kana aiki kai tsaye a kan nodi mai allo, zaman burauza a kan injin da ke da fayil ɗin `node-id` yanzu koyaushe yana amfani da burauza mai tsabta ta Ragon maimakon haɗuwa da burauzarka.
- **Sakamakon ayyukan da aka tsara yana zuwa wayar da aka haɗa ne kawai idan ka kunna shi don wannan aikin.** Rahotannin waya na ayyukan atomatik yanzu a kashe suke ta tsohuwa bayan sabuntawa; ƙara `bridge = true` a saman `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` yana nuna id) don kowane aiki da ya kamata ya aika sakamako zuwa wayarka.

### Matsalolin da aka sani

- **Advisor a kan DGX Spark biyu yana karanta dogayen tambayoyi a hankali.** Yanzu yana riƙe da ma'aunansa a bit 8, wanda ke rubutu da sauri amma yana karanta tambaya a hankali da kusan ninki 1.8 fiye da bit 16: daƙiƙa 206 idan aka kwatanta da daƙiƙa 116 don tokin 40,000 (DGX Spark biyu, matsakaicin tsakiya na tambayoyi goma; [duk lambobin](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Fitowa ta gaba za ta gyara hakan. Idan yawanci kana yin dogayen tambayoyi, saita `advisor_8bit_weights = false` a ƙarƙashin `[features]` a cikin saitin Dreamference a kan injinan biyu sannan ka sake gudanar da `ragon-admin advisor setup` a kan duka biyun.
- **Babu sabuwar manhajar desktop don Windows on Arm.** Wannan sigar ba ta da manhajar desktop ga kwamfutocin Windows masu na'urar sarrafa Arm; manhajar da kake da ita tuni tana nan yadda take, ba a canza ta ko cire ta ba. An haɗa da shirin terminal na `ragon` ga waɗannan kwamfutoci.
