<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# На уровне Anthropic и OpenAI, на вашем собственном оборудовании.

Ragon — это агент для программирования и чат-ассистент, который работает в терминале или в приложении со своим окном. Он читает ваш проект, вносит в него изменения и запускает тесты. Модель работает на компьютере под вашим контролем — такой компьютер называется узлом (node). Можно работать прямо на узле или подключаться к нему с другого компьютера в вашей сети.

Ragon предназначен для разработчиков, которые не хотят отправлять свой код в облако и у которых уже есть DGX Spark, ПК с процессором AMD Ryzen AI Max+ 395 или компьютер на базе Apple silicon либо есть планы использовать одно из этих устройств.

[**Установить**](#install) | [**Поставить звезду Ragon на GitHub**](https://github.com/dreamference/ragon)

## Почему Ragon

- **Облачный аккаунт не нужен.** Вы входите на свой собственный узел. Никакой платы за токены и никакой телеметрии использования. [Подробнее о конфиденциальности](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Веб-поиск — по желанию.** Когда поиск запрашиваете вы или агент, запрос отправляется в поисковую систему и может содержать текст из вашего проекта.
- **Блокируйте сеть для команд агента.** В Linux введите `/airgapped on`. В macOS выполните в терминале `ragon airgapped default on`, затем перезапустите Ragon.
- **Проверяйте соединения.** На узле с Linux, где установлен `strace`, команда `ragon-admin audit egress` показывает, к каким сетевым адресам обращалась тестовая сессия.
- **Открытый исходный код, веса в свободном доступе.** Ragon распространяется по лицензии AGPL v3. Его модель по умолчанию — Qwen3.8-27B, и её веса можно скачать бесплатно.

<a name="install"></a>
## Установка

Чтобы запускать модель, выберите ниже свой узел. Узел уже есть? Переходите к командам для клиента. Предусмотрите на узле 44 GB свободного места на диске; узел на Linux или macOS скачивает около 20 GB весов модели.

Для настройки узла нужны права администратора. Можно сначала [прочитать установщик для Linux и macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### Узел: DGX Spark или совместимая система с 128 GB

На DGX Spark используйте DGX OS 7 или поддерживаемый Ubuntu 24.04 с Docker и NVIDIA Container Toolkit. Для ПК с AMD Ryzen AI Max+ 395 и 128 GB под Ubuntu 24.04 перед запуском той же команды следуйте [руководству по настройке AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/), чтобы зарезервировать память под графику и проверить ядро и Docker Engine.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Когда установщик сообщит, что сервер запущен, откройте терминал в папке с вашим проектом и запустите `ragon`:

```bash
cd your-project && ragon
```

Если компьютер не подходит на роль узла, установщик может установить только клиент, поэтому прочитайте его итоговую сводку.

### Узел: компьютер на Apple silicon с M5 или новее

Нужны macOS 27.2 или новее и Apple Command Line Tools (`xcode-select --install`). Добавьте `--dry-run` после `--role node`, чтобы заранее увидеть шаги.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Узел: Windows 11 с AMD Ryzen AI Max+ 395 (64 GB или больше)

Неподписанная предварительная версия: Smart App Control должен быть отключён. Выполняйте команду в PowerShell, открытом от имени администратора. Новый узел Windows получает веса модели от узла Ragon на Linux ([руководство по узлу Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Клиент: Linux или macOS

Linux (x86-64 или Arm64) либо macOS 12 или новее:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Клиент: Windows 11

Неподписанная предварительная версия: Smart App Control должен быть отключён.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Подробнее: [что нужно вашему компьютеру](https://ragon.dreamference.ai/docs/get-started/system-requirements/) и [руководство по установке](https://ragon.dreamference.ai/docs/get-started/installation/).

## Замеры скорости

| Компьютер | Скорость генерации | Скорость чтения (промпт на 32K токенов) | Дата замера | Методика |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | около 2190 tok/s | 2026-11-21 | [методика](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [методика](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [методика](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 на AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [методика](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux на AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [методика](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Скорость генерации — это число токенов, создаваемых за секунду. Скорость чтения показывает, как быстро модель обрабатывает промпт. Каждая ссылка на методику описывает, с какой нагрузкой тестировался соответствующий компьютер.

## Что можно делать с Ragon

- **Агент в терминале.** Он редактирует файлы, запускает команды и тесты — с учётом ваших настроек песочницы и подтверждения действий. Модель поддерживает до 262 144 токенов контекста; сколько достаётся сессии, зависит от конфигурации вашего узла.
- **Night Shift.** Включите Night Shift на узле с Linux, затем поставьте задачу в очередь командой `/night add`. После каждой локальной задачи остаётся ветка, которую вы можете просмотреть и слить.
- **Чаты и изображения.** В [тесте от 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) DGX Spark с 128 GB обслуживал десять одновременных диалогов. На DGX Spark модель может принимать изображения; узлы на AMD и Apple silicon принимают текст и код.
- **Ваши навыки.** Ragon читает подходящие инструкции `SKILL.md` из Claude Code, Gemini CLI, OpenClaw и Hermes. Команда `ragon skill list` показывает, какие из них доступны.

## Поставьте звезду Ragon на GitHub

Хотите снова найти Ragon, когда ваше оборудование будет готово? Откройте [dreamference/ragon](https://github.com/dreamference/ragon) и нажмите **Star**.

[Ragon ничего не отправляет](https://ragon.dreamference.ai/ru/privacy/)

---

NVIDIA, DGX и DGX Spark — товарные знаки NVIDIA Corporation. AMD и Ryzen — товарные знаки Advanced Micro Devices, Inc. Apple, Mac и macOS — товарные знаки Apple Inc. Windows — товарный знак Microsoft Corporation. Ragon не связан ни с одной из этих компаний и не получил одобрения ни одной из них.
