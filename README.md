<img src="host/app/assets/andromon.svg" alt="Andromon" width="80" height="80">

# Andromon

**[🇬🇧 English](#english)** | **[🇷🇺 Русский](#русский)**

---

## English

**Use an Android tablet as an extra Windows monitor over Wi-Fi or USB.**

Andromon extends your PC's desktop onto a tablet and streams H.264 video.
The tablet app supports touch input, a mouse and a keyboard. Everything connects
over your local network, without accounts or a cloud server.

### Download

**Version 0.1.1:** [release page](https://github.com/sstpnk/andromon/releases/tag/v0.1.1).

| Device | File | Size |
|---|---|---:|
| Windows: installer with driver and firewall setup | [Andromon-Host-0.1.1-Setup.exe](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-Host-0.1.1-Setup.exe) | 2.07 MB |
| Windows: portable package | [Andromon-Host-0.1.1-Portable.zip](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-Host-0.1.1-Portable.zip) | 2.28 MB |
| Android | [Andromon-0.1.1.apk](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-0.1.1.apk) | 184 KB |

File checksums: [SHA256SUMS-0.1.1.txt](https://github.com/sstpnk/andromon/releases/download/v0.1.1/SHA256SUMS-0.1.1.txt).
You do not need to build the project to use these applications.
Release files are built locally. Application builds in GitHub Actions are disabled.

### Features

- **Extended desktop:** Windows sees the tablet as a separate monitor. Move
  windows onto it and arrange its position in Windows display settings.
- **On-demand displays:** the bundled SudoVDA creates a separate monitor for each
  connected tablet, up to four sessions. There are no virtual monitors while idle.
  Disconnecting one tablet removes only its monitor and preserves other sessions.
- **Wi-Fi and USB:** automatic PC discovery and manual address entry.
  USB uses RNDIS/USB tethering and does not require ADB debugging.
- **H.264:** hardware encoding through Windows Media Foundation with an OpenH264
  software fallback; decoding through Android MediaCodec.
- **Network adaptation:** automatic bitrate and FPS adjustments, manual quality
  profiles, and encrypted UDP video with a TLS/TCP fallback if UDP stops working.
- **Input:** touch or trackpad mode, two-finger scrolling, and external mice and
  keyboards. Open the tablet overlay menu using its touchscreen.
- **Automatic reconnect:** trusted PCs are remembered. Returning to the app or
  recovering from a temporary network interruption does not require another PIN.
- **Compact interface:** a host tray icon without a terminal window, plus
  fullscreen video and a small overlay in the tablet's selected corner.
- **Optional diagnostics:** logging is off by default and can be enabled separately
  on the PC and tablet.

### Requirements

| | Required |
|---|---|
| PC | Windows 10/11 x64 and a graphics driver supporting Windows Graphics Capture |
| Tablet | Android 6.0 or later with a compatible H.264 decoder |
| Wi-Fi | PC and tablet on the same accessible local network; the PC may use Ethernet |
| USB | A data-capable USB cable and a working RNDIS/USB tethering mode on the tablet |

Windows administrator rights are needed to install the driver and configure the
firewall or USB network. Normal host operation does not require elevation.
SudoVDA uses a self-signed upstream code-signing certificate, not Microsoft WHQL.
Setup and the portable EXE ask for explicit approval before adding this exact
certificate to Windows Trusted Root and Trusted Publishers. The shared driver and
certificate remain after uninstalling Andromon. See [driver details](docs/VDD_ON_DEMAND.md).
For Wi-Fi, use a trusted network with the Windows **Private** profile: the installer
creates application rules restricted to the local subnet in that profile.

### First connection over Wi-Fi

1. Run **Setup** on the PC and accept the Windows prompt. It installs the host,
   prepares the signed virtual display driver and configures the firewall.
   You can also enable startup when signing in to Windows.
2. Open **Andromon Host** from the Start menu and select **Wi-Fi**.
   **Проверка (Test)** tests the virtual display, capture and H.264
   without a tablet. The result remains visible in the host window.
3. Install the APK on the tablet and open **Andromon**. If prompted, allow Android
   to install this APK from your chosen file manager or browser.
4. Select **Wi-Fi**, then choose the discovered PC. If discovery does not find it,
   enter the address shown by the host and tap **Подключить (Connect)**.
5. On the first connection, enter the six-digit code from the host window on the tablet.
6. Open Windows display settings, position the extra display and move a window onto it.

The default resolution is **1280×800**, a starting point for smaller tablet screens.
Resolution and quality can be changed after connecting.

#### Portable host

Extract the Portable ZIP and run `andromon-host.exe`. The driver and its setup
files are embedded in the EXE. If the driver has not been prepared, the host offers
to install it. Network connections also require a firewall rule for the host.
No scripts or separate driver files need to be run. The portable ZIP contains only
the EXE and license notices. Use the **network icon** in the host if a firewall rule
is needed. Setup provides automatic configuration and removal through Windows.

### Connecting over USB

USB provides a **local network between the PC and tablet**, rather than an ADB tunnel.
The tablet does not need internet access.

1. Connect the tablet using a data-capable USB cable.
2. Enable **USB tethering** in Android. Some older devices first require selecting
   **RNDIS / USB Ethernet** in their USB configuration, then enabling tethering
   without disconnecting the cable. Setting names vary between devices.
3. Select **USB** in the host. Check that a live USB address appears. If needed,
   click the **network icon**, read its explanation and accept the Windows prompt. The host also shows
   driver readiness and the state of TCP 44777/44778 and UDP discovery 44780.
4. Select **USB** on the tablet, then discover the PC or enter the displayed address.
   Connect as usual.

To confirm that traffic uses the cable, turn off Wi-Fi on the tablet.
Selecting **Wi-Fi** in the host removes its USB firewall configuration and restores
owned adapter changes where safe. Restoration records for missing adapters are
preserved; they do not prevent selecting Wi-Fi. Some devices return
to MTP after the cable is reconnected; enable their network mode again if this happens.

USB has been tested on a Lenovo TB3-X70L running Android 6.0. RNDIS and USB tethering
support depend on the device. Automatic host configuration expects one active
USB network adapter belonging to a tablet.

### Host controls

Status and connection instructions are on the left. The right column contains
download and theme icons, a clickable version number, the local display/encoder
test, network settings, Wi-Fi/USB selection and trusted devices. Network settings
explain their firewall action before requesting administrator permission.
Click the version to check the latest stable GitHub release; a newer release
offers to open its download page. Updates are not installed automatically.

### Tablet controls

The connection screen uses a compact PC list. Select a computer and tap
**Connect (Подключить)**; **By IP (По IP)** opens manual address entry.
Resolution and quality sit below the list. The header opens app settings and
switches the saved light/dark theme, using the same palette and Tabler icons as the host.
In app settings, tap **Version v0.1.1 (Версия v0.1.1)** to check stable GitHub releases.
A newer version offers to open the release page for a manual download.

The **☰ · PC name · connection details** overlay sits above the video.
Its menu has these items, in order. The current Android menu labels are included below.

| Item | Contents |
|---|---|
| **Send commands (Отправить команды)** | Right mouse button, Esc, Win |
| **Connection settings (Настройки подключения)** | Resolution, rotation, quality, touch/trackpad and diagnostic logging |
| **Overlay settings (Настройка плашки)** | One of four corners and a connection-details checkbox |
| **Disconnect (Отключить)** | Ends the session and stops automatic reconnects |

The overlay defaults to the bottom-left corner with connection details enabled.
Settings are saved. Video fills the available area while preserving its aspect
ratio; menus open on top of it.

Supported resolutions: **800×600, 1024×600, 1024×768, 1280×720, 1280×800,
1366×768, 1440×900, 1600×900, 1920×1080, 1920×1200**, with portrait rotation available.
The actual maximum depends on the tablet's decoder. Unsupported sizes may be
rejected: an older tablet may support 1920×1080 but not 1920×1200.

When duplicating a display through Windows, the physical display's settings apply.
Change its resolution in Windows. Choose **Extend** for a separate desktop area.
Mirroring without the virtual display driver is not implemented.

### Trust and reconnects

Control messages, pairing and fallback video use TLS. UDP video uses AES-256-GCM;
its keys are exchanged over the protected channel and renewed for every session.
The client pins the trusted PC's key and encrypts the saved token using Android Keystore.

After the first successful connection, the app remembers the PC and selected
connection mode. It reconnects when returning from the background or recovering
from a temporary interruption. **Disconnect** and **Cancel** stop retries until
the next manual connection. A changed PC key or revoked access requires manual
action and is not bypassed by automatic retries. Manage trusted tablets through
**Устройства (Devices)** in the host.

No external infrastructure is used. The application does not require a cloud server,
registration or forwarding ports to the internet.

### Diagnostics

Diagnostic logging is **off by default**. Changes take effect immediately without
reconnecting and are saved separately on each side:

- **Windows:** right-click the tray icon → **Диагностические журналы (Diagnostic logging)**.
- **Android:** use the checkbox in **App settings (Настройки приложения)** or **☰ → Настройки подключения (Connection settings)**.

Host log: `%APPDATA%\andromon\diagnostics.log`. Android stores `diagnostics.log`
and a limited number of `report-*.log` files in the app's files directory and writes
diagnostic messages to logcat. Disabling logging stops these writes and new reports;
existing files are preserved. Windows and Android system crash handling remains enabled.

| Problem | Check |
|---|---|
| PC is not discovered | Same local network, matching Wi-Fi/USB mode, network profile and firewall rules; try the host's displayed address |
| No USB network | Data-capable cable, RNDIS and enabled USB tethering; reconnecting the cable may reset the USB mode |
| Virtual display could not be prepared | The Check host result, installed VDD and availability of a free virtual display |
| Unsupported resolution | Choose 1280×800 or a smaller size; H.264 capabilities depend on the decoder |
| Video is slow | Lower the resolution or select automatic/economy quality |
| Automatic reconnect does not start | Connect manually once after a manual disconnect; also check trust for the PC |

### Building from source

#### Windows Host

You need Windows x64, Rust MSVC and Visual Studio Build Tools with C++ and the
Windows SDK. The dependency script downloads pinned NASM, NSIS and signed VDD
versions and checks their SHA-256 hashes.

```powershell
git clone https://github.com/sstpnk/andromon.git
cd andromon
.\tools\fetch-host-dependencies.ps1
.\tools\build-host.ps1 -Configuration Release -Verify -ReleaseTests -Package
```

The EXE, Setup and Portable ZIP appear in `dist/`. Native WGC/VDD checks require
an interactive Windows session and the installed driver. The `-Verify` option
runs the regular unit tests and Clippy.

#### Android

You need JDK 17+ and Android SDK Platform 35, Build Tools 35.0.0 and Platform Tools,
with `adb` on PATH. Gradle runs through the wrapper.

```powershell
.\tools\build-android.ps1 -Verify
```

The script builds a release APK, runs tests/lint and verifies the signature.
The first build creates a local signing key in `android/signing/`; the key and its
password are excluded from Git. Your own build's key differs from the published
release APK's key, so these builds cannot be installed over each other as normal updates.

### Repository layout and documentation

| Directory | Contents |
|---|---|
| `host/` | Rust workspace: app, displays, capture, encoding, networking, input and trust |
| `android/` | Native Kotlin client and protocol module |
| `driver/` | SudoVDA notices and legacy MttVDD source reference |
| `tools/` | Build, packaging, installation and verification scripts |
| `docs/` | Architecture, protocol, results and remaining work |

- [Changelog](CHANGELOG.md)
- [Architecture](docs/architecture/ARCHITECTURE.md) and [protocol](docs/protocol/PROTOCOL.md)
- [Remaining work](docs/REMAINING_WORK.md)
- [Size and memory measurements](docs/OPTIMIZATION.md)

The on-demand backend has native coverage for zero idle monitors, two independent
TLS/H.264 streams, four concurrent displays and removal of one display while
preserving another. Lenovo image, input, mode changes and reconnects were accepted.
Two physical tablets have not been tested simultaneously.
Local test-bench latency is not the same as latency to the tablet's screen.
The Wi-Fi availability warning was checked manually on Lenovo. Direct Android RAM
metrics are unavailable because ADB has not been authorized.

### License

Andromon's code is licensed under [MIT](LICENSE). SudoVDA ships
with its own [license notice](driver/LICENSE.sudovda) and
[source notice](driver/UPSTREAM.md). Host dependency licenses are included in
`THIRD_PARTY_NOTICES.txt` in the distribution.

---

**[🇬🇧 English](#english)** | **[🇷🇺 Русский](#русский)**

## Русский

**Android-планшет как дополнительный монитор Windows — по Wi-Fi или USB.**

Andromon расширяет рабочий стол ПК на экран планшета и передаёт изображение H.264.
Приложение на планшете поддерживает сенсорный ввод, мышь и клавиатуру. Подключение
проходит по локальной сети, без аккаунтов и облачного сервера.

### Скачать

**Версия 0.1.1:** [страница релиза](https://github.com/sstpnk/andromon/releases/tag/v0.1.1).

| Устройство | Файл | Размер |
|---|---|---:|
| Windows: установка с настройкой драйвера и брандмауэра | [Andromon-Host-0.1.1-Setup.exe](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-Host-0.1.1-Setup.exe) | 2,07 МБ |
| Windows: переносная поставка | [Andromon-Host-0.1.1-Portable.zip](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-Host-0.1.1-Portable.zip) | 2,28 МБ |
| Android | [Andromon-0.1.1.apk](https://github.com/sstpnk/andromon/releases/download/v0.1.1/Andromon-0.1.1.apk) | 184 КБ |

Контрольные суммы файлов: [SHA256SUMS-0.1.1.txt](https://github.com/sstpnk/andromon/releases/download/v0.1.1/SHA256SUMS-0.1.1.txt).
Собирать проект для использования готовых приложений не нужно.
Релиз содержит готовые локальные сборки. Сборка приложений в GitHub Actions отключена.

### Возможности

- **Расширенный рабочий стол:** Windows видит планшет как отдельный монитор;
  на него можно переносить окна и выбирать расположение в настройках дисплея.
- **Экраны по требованию:** встроенный SudoVDA создаёт отдельный монитор для
  каждого подключённого планшета, до четырёх сеансов. В простое виртуальных
  экранов нет. Отключение одного планшета не прерывает остальные сеансы.
- **Wi-Fi и USB:** автоматическое обнаружение компьютеров и ручной ввод адреса.
  USB работает через сетевой режим RNDIS/USB-модема, без отладки ADB.
- **H.264:** аппаратное кодирование через Windows Media Foundation с программным
  резервом OpenH264; декодирование средствами Android MediaCodec.
- **Адаптация к сети:** автоматическое изменение битрейта и FPS, ручные профили
  качества, зашифрованное UDP-видео с переходом на TLS/TCP при проблемах с UDP.
- **Управление:** тач или трекпад, прокрутка двумя пальцами, внешние мышь и
  клавиатура. Меню плашки открывается касанием экрана планшета.
- **Автоподключение:** доверенный ПК запоминается; возврат в приложение и временный
  сетевой разрыв восстанавливают соединение без повторного PIN.
- **Компактный интерфейс:** хост работает в трее без терминала; на планшете —
  полноэкранное видео и небольшая плашка в выбранном углу.
- **Журналы по запросу:** выключены по умолчанию, включаются отдельно на ПК и планшете.

### Требования

| | Требуется |
|---|---|
| ПК | Windows 10/11 x64, графический драйвер с поддержкой Windows Graphics Capture |
| Планшет | Android 6.0 или новее, совместимый H.264-декодер |
| Wi-Fi | ПК и планшет в одной доступной локальной сети; ПК может быть подключён Ethernet-кабелем |
| USB | Кабель с передачей данных и рабочий режим RNDIS/USB-модема на планшете |

Администратор Windows нужен для установки драйвера и настройки брандмауэра/USB.
SudoVDA использует самоподписанный сертификат upstream-издателя, а не Microsoft WHQL.
Setup и portable EXE запрашивают явное согласие на добавление именно этого сертификата
в доверенные корневые сертификаты и доверенные издатели Windows. Общий драйвер и
сертификат сохраняются после удаления Andromon. [Подробности](docs/VDD_ON_DEMAND.md).
Для обычной работы хоста повышение прав не требуется. Для Wi-Fi используйте
доверенную сеть с профилем Windows **«Частная»**: установщик создаёт правила для
приложения и локальной подсети в этом профиле.

### Первое подключение по Wi-Fi

1. Запустите **Setup** на ПК и подтвердите запрос Windows. Он установит хост,
   подготовит подписанный виртуальный драйвер и правила брандмауэра. При желании
   включите запуск при входе в Windows.
2. Откройте **Andromon Host** через меню «Пуск». Выберите **Wi-Fi**.
   Кнопка **«Проверка»** проверяет виртуальный экран, захват и H.264 без планшета;
   результат остаётся в окне приложения.
3. Установите APK на планшет и откройте **Andromon**. При необходимости разрешите
   Android установку этого APK из выбранного файлового менеджера или браузера.
4. Выберите **Wi-Fi** и найденный ПК. Если поиск не находит компьютер, введите
   адрес из окна хоста и нажмите **«Подключить»**.
5. При первом подключении введите шестизначный код из окна хоста на планшете.
6. Откройте параметры дисплеев Windows, задайте расположение дополнительного
   экрана и перенесите на него нужное окно.

Выбранное по умолчанию разрешение — **1280×800**. Это отправная точка для планшетов
с небольшим экраном; разрешение и качество можно изменить после подключения.

#### Переносной хост

Распакуйте Portable ZIP и запустите `andromon-host.exe`. Драйвер и необходимые
установочные файлы встроены в EXE; при отсутствии подготовленного драйвера хост
предложит его установить. Для подключения по сети потребуется разрешение хоста
в брандмауэре — **значок сети** в хосте. Запускать скрипты или
устанавливать отдельные файлы драйвера не нужно: в ZIP только EXE и лицензии.
Setup удобнее, если нужна автоматическая настройка и удаление через Windows.

### Подключение по USB

USB используется как **локальная сеть между ПК и планшетом**, а не как ADB-туннель.
Интернет на планшете не требуется.

1. Подключите планшет к ПК кабелем с передачей данных.
2. В Android включите **«USB-модем»**. На некоторых старых устройствах сначала
   нужно выбрать **RNDIS / USB Ethernet** в конфигурации USB, затем включить модем,
   не отсоединяя кабель. Названия пунктов зависят от прошивки.
3. В хосте выберите **USB** и проверьте, появился ли действующий USB-адрес.
   При необходимости нажмите **значок сети**, прочитайте пояснение и подтвердите запрос Windows.
   Хост показывает состояние драйвера, TCP 44777/44778 и поиска UDP 44780.
4. На планшете также выберите **USB**, найдите ПК или введите показанный адрес.
   Подключитесь обычным способом.

Для проверки передачи именно по кабелю можно отключить Wi-Fi планшета.
При выборе **Wi-Fi** в хосте отключаются его USB-правила и безопасно возвращаются
изменённые им параметры адаптера. Запись восстановления отсутствующего адаптера
сохраняется и не мешает выбрать Wi-Fi. После переподключения
кабеля некоторые прошивки возвращаются в MTP — тогда сетевой режим нужно включить заново.

USB проверен на Lenovo TB3-X70L с Android 6.0. Поддержка RNDIS и USB-модема зависит
от конкретного устройства; автоматическая настройка хоста рассчитана на один активный
USB-сетевой адаптер планшета.

Неиспользуемый виртуальный экран отключается автоматически. Встроенный подписанный
драйвер требует минимум одну подготовленную цель, поэтому Windows может перечислять
один отключённый VDD. Резерв из четырёх убран; физические мониторы сохраняются.

### Управление хостом

Слева находятся состояние и инструкции подключения. Справа — скачивание клиента,
тема, номер версии, тест экрана/кодирования, настройки сети, выбор Wi-Fi/USB и
доверенные устройства. Сетевые настройки объясняют действие с брандмауэром до UAC.
Клик по версии проверяет последний стабильный релиз GitHub; при наличии новой
версии можно открыть страницу скачивания. Автоматической установки нет.

### Управление на планшете

Экран подключения показывает компактный список ПК. Выберите компьютер и нажмите
**«Подключить»**; **«По IP»** открывает ручной ввод адреса. Разрешение и качество
находятся под списком. В заголовке — настройки приложения и переключение сохраняемой
светлой/тёмной темы; палитра и Tabler Icons общие с хостом.
В настройках ссылка **«Версия v0.1.1»** проверяет стабильные релизы GitHub и при
наличии новой версии предлагает открыть страницу для ручного скачивания.

Плашка **☰ · имя ПК · параметры подключения** отображается поверх видео.
Пункты меню расположены в таком порядке:

| Пункт | Что внутри |
|---|---|
| **Отправить команды** | Правая кнопка мыши, Esc, Win |
| **Настройки подключения** | Разрешение, поворот, качество, тач/трекпад, диагностические журналы |
| **Настройка плашки** | Один из четырёх углов и флажок деталей подключения |
| **Отключить** | Завершение сеанса и остановка автоподключения |

По умолчанию плашка находится слева внизу, детали включены. Изменения сохраняются.
Видео занимает доступную область экрана с сохранением пропорций; меню открываются поверх него.

Поддерживаемые разрешения: **800×600, 1024×600, 1024×768, 1280×720, 1280×800,
1366×768, 1440×900, 1600×900, 1920×1080, 1920×1200**; доступен портретный поворот.
Фактический максимум зависит от декодера планшета. Неподдерживаемый размер может
быть отклонён — например, старый планшет может поддерживать 1920×1080, но не 1920×1200.

При дублировании через Windows используются параметры физического экрана;
изменяйте его разрешение в Windows. Для отдельной рабочей области выберите **«Расширить»**.
Дублирование без виртуального драйвера не реализовано.

### Доверие и восстановление соединения

Управление, сопряжение и резервное видео используют TLS. UDP-видео шифруется
AES-256-GCM, а его ключи передаются по защищённому каналу и обновляются для каждого сеанса.
Клиент закрепляет ключ доверенного ПК; токен хранится с шифрованием Android Keystore.

После первого успешного подключения приложение запоминает ПК и выбранный способ связи.
При возврате из фона или временном разрыве соединение восстанавливается автоматически.
**«Отключить»** и **«Отмена»** останавливают повторы до нового ручного подключения.
Изменение ключа ПК или отзыв доступа требуют ручного действия и не обходятся автоповтором.
Доверенные планшеты управляются кнопкой **«Устройства»** в хосте.

Внешняя инфраструктура не используется: приложение не требует облачного сервера,
регистрации или перенаправления портов в интернет.

### Диагностика

Диагностические журналы **по умолчанию выключены**. Переключение применяется сразу
без переподключения и сохраняется отдельно на каждой стороне:

- **Windows:** правый клик по значку в трее → **«Диагностические журналы»**.
- **Android:** флажок в **«Настройках приложения»** либо **☰ → Настройки подключения**.

Журнал хоста: `%APPDATA%\andromon\diagnostics.log`. Android сохраняет `diagnostics.log`
и ограниченное число `report-*.log` в папке файлов приложения и пишет сообщения в logcat.
Выключение прекращает диагностические записи и создание отчётов; старые файлы сохраняются.
Системная обработка аварий Windows/Android продолжает работать.

| Проблема | Что проверить |
|---|---|
| ПК не найден | Одинаковая локальная сеть, выбранный Wi-Fi/USB, профиль и правила брандмауэра; попробуйте адрес из окна хоста |
| По USB нет сети | Кабель с данными, RNDIS и включённый USB-модем; после переподключения кабеля режим мог сброситься |
| Не подготовлен виртуальный экран | Результат кнопки «Проверка», установленный VDD и наличие свободного виртуального экрана |
| Разрешение не поддерживается | Выберите 1280×800 или меньший размер; возможности H.264 зависят от декодера |
| Изображение тормозит | Уменьшите разрешение или выберите «Автоматически»/экономичное качество |
| Автоподключение не запускается | После ручного отключения нужно один раз подключиться вручную; также проверьте доверие к ПК |

### Сборка из исходников

#### Windows Host

Нужны Windows x64, Rust MSVC и Visual Studio Build Tools с C++ и Windows SDK.
Скрипт загрузки получает закреплённые версии NASM, NSIS и подписанного VDD с проверкой SHA-256.

```powershell
git clone https://github.com/sstpnk/andromon.git
cd andromon
.\tools\fetch-host-dependencies.ps1
.\tools\build-host.ps1 -Configuration Release -Verify -ReleaseTests -Package
```

Готовые EXE, Setup и Portable ZIP появятся в `dist/`. Нативные проверки WGC/VDD
требуют интерактивного сеанса Windows и установленного драйвера; обычные unit-тесты
и Clippy выполняются параметром `-Verify`.

#### Android

Нужны JDK 17+ и Android SDK: Platform 35, Build Tools 35.0.0 и Platform Tools
с `adb` в PATH. Gradle запускается через wrapper.

```powershell
.\tools\build-android.ps1 -Verify
```

Скрипт собирает release APK, проверяет тесты/lint и подпись. При первой сборке он
создаёт локальный ключ в `android/signing/`; ключ и пароль исключены из Git.
Собственный ключ сборки отличается от ключа готового релизного APK: такие сборки
нельзя устанавливать поверх друг друга как обычное обновление.

### Структура и документация

| Каталог | Содержимое |
|---|---|
| `host/` | Rust workspace: приложение, дисплеи, захват, кодирование, сеть, ввод и доверие |
| `android/` | Нативный Kotlin-клиент и модуль протокола |
| `driver/` | Лицензии SudoVDA и исходники прежнего MttVDD для справки |
| `tools/` | Сборка, упаковка, установка и проверки |
| `docs/` | Архитектура, протокол, результаты и оставшиеся задачи |

- [История выпусков](CHANGELOG.md)
- [Архитектура](docs/architecture/ARCHITECTURE.md) и [протокол](docs/protocol/PROTOCOL.md)
- [План оставшихся работ](docs/REMAINING_WORK.md)
- [Измерения размера и памяти](docs/OPTIMIZATION.md)

Нативные проверки нового драйвера подтвердили ноль экранов в простое, два независимых
TLS/H.264-потока, четыре одновременных экрана и удаление одного без нарушения другого.
На Lenovo приняты изображение, ввод, смена режимов и переподключения.
Два физических планшета одновременно не проверены.
Измеренная локальная задержка тестового стенда не является задержкой до экрана планшета.
Предупреждение о доступности Wi-Fi проверено вручную на Lenovo; прямые метрики
ОЗУ Android не получены из-за недоступного авторизованного ADB.

### Лицензия

Код Andromon — [MIT](LICENSE). SudoVDA поставляется с собственным
[лицензионным уведомлением](driver/LICENSE.sudovda) и [уведомлением об исходниках](driver/UPSTREAM.md).
Лицензии зависимостей включены в поставку хоста в `THIRD_PARTY_NOTICES.txt`.
