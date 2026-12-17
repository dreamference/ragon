## Ragon 0.9.10.1

**Ragon 0.9.10.1 inaongeza node mbili: PC ya Windows 11 yenye AMD Ryzen AI Max, na Mac ya Apple silicon (M5 Max, M5 Pro).** Zote mbili zinahudumia modeli ileile kama node nyingine, na wateja kwenye mtandao wako wanazipata zenyewe. Injini ni zile za 0.9.10, bila mabadiliko.

### Unachopata

- **Node ya Windows:** `install.ps1 -Role node` inasakinisha node kama huduma ya Windows inayoanza pamoja na PC, hata kama hakuna aliyeingia. Wateja wanaipata kwenye mtandao binafsi, wanaoanishwa nayo, wanaendesha kazi juu yake na kuipa kazi za Night Shift; node ya DGX Spark inaweza kunakili modeli yake kwake (`sync-model`, huendelea kwa hash baada ya kukatika). Huduma husimamisha injini PC inapopungukiwa na kumbukumbu na kuianzisha tena kumbukumbu inaporudi.
- **Node ya Mac ya Apple silicon:** `install.sh --role node` kwenye macOS 27.2 au mpya zaidi inasakinisha node kama huduma ya mfumo inayoanza pamoja na Mac, hata kama hakuna aliyeingia, na inahudumia modeli kwa mtandao wako wa ndani kwenye port 8000.
- **Kuoanisha na Night Shift kutoka kwa kila mteja:** wateja wa Linux, macOS na Windows wanaoanishwa na node na kuipa kazi za Night Shift kwa `ragon` peke yake, bila `ragon-admin`.

### Kabla na baada ya kusasisha

1. **Kusasisha:** sasisha mteja au node ya Windows kwa `ragon update`, au endesha tena kisakinishi cha toleo (`install.sh`, `install.ps1`).
2. **Node ya Mac:** isasishe kwa kuendesha tena `install.sh --role node`; `ragon update` kwenye Mac inasasisha mteja wako mwenyewe tu.
3. **Node ya Windows baada ya umeme kukatika:** baadhi ya PC hubaki zimezimwa umeme unaporudi. Washa "restore on AC power loss" (rejesha baada ya umeme kukatika, au mpangilio uleule kwa jina jingine) kwenye firmware ya PC, au bonyeza kitufe cha kuwasha mara moja; huduma ya node kisha inaanza yenyewe, bila mtu yeyote kuingia.

### Usalama

- **Imerekebishwa: mteja kwenye mtandao angeweza kupita ukaguzi wa akaunti ya kwanza.** Lango la modeli na huduma ya akaunti zilisoma vichwa vya maombi kwa njia tofauti, hivyo ombi kutoka mtandaoni lingeweza kupita kama la ndani. 0.9.10 ina dosari hii: sasisha kila node na kila mteja.

### Masuala yanayojulikana

- **Node ya Windows bila utafutaji wa wavuti, sauti, utafutaji wa picha na forge:** node inahudumia modeli, kazi na Night Shift; hivi vinne vinakuja katika 0.9.11. Utafutaji wa wavuti wa mteja mwenyewe unaendelea kufanya kazi.
- **Node ya Windows, itakaguliwa katika 0.9.11:** ukaguzi wa mtandao (`ragon-admin audit egress`), uingizaji wa picha na matokeo yaliyopangwa, na takwimu zake za kumbukumbu zaidi ya hali ya kupumzika. Zamu ndefu ya Work huko ilichukua 191 s; kikomo cha muda kilichowekwa kwa node kinakuja katika 0.9.11.
- **Node ya Mac: inahudumia modeli tu.** Haiendeshi kazi, haipokei kuoanisha, nakala ya modeli wala kazi za Night Shift, na bado haina programu za ujumbe za simu, utafutaji wa wavuti, sauti, utafutaji wa picha, forge wala ukaguzi wa mtandao; hivi vinakuja katika 0.9.11, pamoja na takwimu zake za kumbukumbu. Itumie kwenye mtandao unaoaminika tu: kama injini ya Mac ya 0.9.10, haikagui kuingia wala ufunguo wa API kwenye port 8000.
- **Kumbukumbu ya Windows ikiwa bila kazi (W2)** kutoka 0.9.10 haijabadilika: injini isiyofanya kazi yenye muktadha wa 32K inashikilia GiB 1.1 hadi 1.5 zaidi ya lengo.
