## Ragon 0.9.10.1

**Ragon 0.9.10.1 inaongeza node mbili: PC ya Windows 11 yenye AMD Ryzen AI Max, na Mac ya Apple silicon (M5 Max, M5 Pro).** Zote mbili zinahudumia modeli ileile kama node nyingine, na wateja kwenye mtandao wako wanazipata zenyewe. Injini ni zile za 0.9.10, bila mabadiliko.

### Unachopata

- **Node ya Windows:** `install.ps1 -Role node` inasakinisha node kama huduma ya Windows inayoanza pamoja na PC, hata kama hakuna aliyeingia. Wateja wanaipata kwenye mtandao binafsi, wanaoanishwa nayo, wanaendesha kazi juu yake na kuipa kazi za Night Shift; node ya DGX Spark inaweza kunakili modeli yake kwake (`sync-model`, huendelea kwa hash baada ya kukatika). Huduma husimamisha injini PC inapopungukiwa na kumbukumbu na kuianzisha tena kumbukumbu inaporudi.
- **Node ya Mac ya Apple silicon:** `install.sh --role node` kwenye macOS 27.2 au mpya zaidi inasakinisha node kama huduma ya mfumo inayoanza pamoja na Mac, hata kama hakuna aliyeingia, na inahudumia modeli kwa mtandao wako wa ndani kwenye port 8000.
- **Kuoanisha na Night Shift kutoka kwa kila mteja:** wateja wa Linux, macOS na Windows wanaoanishwa na node na kuipa kazi za Night Shift kwa `ragon` peke yake, bila `ragon-admin`.

### Kabla na baada ya kusasisha

1. **Kusasisha:** sasisha mteja au node ya Windows kwa `ragon update`, au endesha tena kisakinishi cha toleo (`install.sh`, `install.ps1`).
2. **Node ya Mac:** isasishe kwa kuendesha tena `install.sh --role node`; `ragon update` kwenye Mac inasasisha mteja wako mwenyewe tu.

### Masuala yanayojulikana

- **Node ya Windows bila utafutaji wa wavuti, sauti, utafutaji wa picha na forge:** node inahudumia modeli, kazi na Night Shift; hivi vinne vinakuja katika 0.9.11. Utafutaji wa wavuti wa mteja mwenyewe unaendelea kufanya kazi.
- **Node ya Mac: inahudumia modeli tu.** Haiendeshi kazi, haipokei kuoanisha, nakala ya modeli wala kazi za Night Shift, na bado haina utafutaji wa wavuti, sauti, utafutaji wa picha, forge wala ukaguzi wa mtandao. Itumie kwenye mtandao unaoaminika tu: kama injini ya Mac ya 0.9.10, haikagui kuingia wala ufunguo wa API kwenye port 8000.
- **Kumbukumbu ya Windows ikiwa bila kazi (W2)** kutoka 0.9.10 haijabadilika: injini isiyofanya kazi yenye muktadha wa 32K inashikilia GiB 1.1 hadi 1.5 zaidi ya lengo.
