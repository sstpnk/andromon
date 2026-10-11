<!--
Рабочий материал (research artifact). Собран 2026-10-11 проверкой crates.io API
(версии и даты — из versions[].created_at, не по памяти) и чтением исходников
там, где README недостаточно. Не является частью спецификации andromon:
нормативные решения — в docs/architecture/ARCHITECTURE.md.
-->

# Обзор Rust-крейтов для Windows-хоста беспроводного второго дисплея

**Проект:** Andromon — HOST-приложение (аналог spacedesk / SlothMon). Windows 10/11, MSVC, трей-приложение.
**Лицензия проекта:** MIT → все зависимости обязаны быть permissive (MIT / Apache-2.0 / BSD / Zlib / ISC / 0BSD / Unlicense / WTFPL).
**Дата сбора данных:** 2026-10-11. Все версии и даты взяты из `https://crates.io/api/v1/crates/<name>` (поле `versions[].created_at` для `max_stable_version`), а не из памяти.

> ⚠️ **Три БЛОКЕРА, найденных при проверке — не тащить в дерево зависимостей:**
> 1. **`x264` (0.5.0, MIT-обёртка) → внутри GPL-2.0+ `libx264`.** Обёртка MIT, но линкуемый код GPL. Для MIT-проекта это отравление лицензии. **BLOCKER.**
> 2. **`slint` 1.18.1 — `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`.** MIT-опции нет вообще. Для MIT-проекта использовать нельзя без покупки/смены лицензии. **BLOCKER.**
> 3. **`amf-rs` 0.1.0 — `GPL-3.0-or-later`.** Единственная найденная Rust-обёртка AMF — GPL. **BLOCKER.**

---

## 1. Захват экрана на Windows

| crate | версия | дата | лицензия | вердикт |
|---|---|---|---|---|
| **windows-capture** | **2.0.1** | **2026-08-08** | MIT | ✅ **Выбор №1.** Windows.Graphics.Capture + DXGI Desktop Duplication, всё нужное есть |
| scap | 0.0.8 | 2024-12-10 | MIT | ⚠️ Кросс-платформенная обёртка, снаружи удобная, но 0.0.x и внутри тот же `windows-capture` |
| windows | 0.62.2 | 2025-10-06 | MIT OR Apache-2.0 | ✅ Обязательная база: официальные привязки, всё нужное покрытие есть |
| windows-future | 0.100.0 | 2026-09-03 | MIT OR Apache-2.0 | ✅ Нужен, если работать с WinRT-асинхронщиной (`IAsyncOperation`) напрямую |
| windows-sys | 0.61.2 | 2025-10-06 | MIT OR Apache-2.0 | ➖ Только raw FFI-таблицы; для WinRT-захвата не подходит, для `SendInput`/pipe — да |
| xcap | 0.9.8 | 2026-08-01 | Apache-2.0 | ❌ Скриншоты, не видеопоток. Не тот инструмент |
| screenshots | 0.8.10 | 2024-03-01 | Apache-2.0 | ❌ То же, плюс простаивает с 2024 |

### Детали по `windows-capture` 2.0.1 (проверено по исходникам, а не по README)

Наличие всех требований из задания подтверждено чтением `src/settings.rs`, `src/frame.rs`, `src/monitor.rs`:

| Требование | Есть? | Как именно |
|---|---|---|
| Захват **одного конкретного монитора** | ✅ | `Monitor::enumerate()`, `Monitor::from_index(usize)` (нумерация **с 1**), `Monitor::primary()`. Есть `name()` (friendly name через `DisplayConfigGetDeviceInfo`), `device_name()`, `width()`, `height()`, refresh rate |
| **Zero-copy GPU-текстуры (D3D11)** | ✅ | `Frame::as_raw_texture() -> &ID3D11Texture2D`, `as_raw_surface() -> &IDirect3DSurface`, `device() -> &ID3D11Device`, `device_context() -> &ID3D11DeviceContext`, `desc() -> &D3D11_TEXTURE2D_DESC`. CPU-копия (`frame.buffer()`) — **опциональна**, это отдельный вызов |
| **Тоггл курсора** | ✅ | `CursorCaptureSettings::{Default, WithCursor, WithoutCursor}` |
| **«Только при изменении» / dirty region** | ✅ | `DirtyRegionSettings::{Default, ReportOnly, ReportAndRender}` + `Frame::dirty_regions() -> Vec<DirtyRegion>` |
| **Таймстемпы кадров** | ✅ | `Frame::timestamp() -> windows::Foundation::TimeSpan` (SystemRelativeTime) |
| Троттлинг частоты | ✅ | `MinimumUpdateIntervalSettings::Custom(Duration)` — это OS-сайд троттлинг, **не** гарантия FPS; пейсинг делать самому |
| Формат цвета | ✅ | `ColorFormat::{Rgba8, Bgra8, Rgba16F}` — для H.264 логично `Bgra8` |
| Обрезка (crop) на GPU | ✅ | `Frame::buffer_crop(x0,y0,x1,y1)` через `CopySubresourceRegion` |
| Без рамки захвата | ✅ | `DrawBorderSettings::{Default, WithBorder, WithoutBorder}` (на Win11 22H2+ рамка и так опциональна) |

**Форма API — callback, не итератор:**

```rust
impl GraphicsCaptureApiHandler for Capture {
    type Flags = (i32, i32);
    type Error = Box<dyn std::error::Error + Send + Sync>;
    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> { … }
    fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<(), Self::Error> { … }
    fn on_closed(&mut self) -> Result<(), Self::Error> { … }
}
Capture::start(settings)?; // «захватывает» текущий поток; возвращается по control.stop()
```

`Capture::start` **блокирует вызывающий поток** — запускать на выделенном capture-потоке, а не на главном (главный нужен event loop'у трея, см. §3).

**Известные проблемы / подводные камни:**
- `Capture::start` занимает поток и внутри крутит свой message pump → не вызывать из главного потока GUI.
- WinRT требует инициализации COM-апартамента (`RoInitialize`/`CoInitializeEx` MTA) на потоке захвата.
- **Виртуальные дисплеи:** Windows.Graphics.Capture работает только с реально существующими в системе `HMONITOR`/display path. Виртуальный монитор (IddCx-драйвер) в системе виден как обычный монитор, поэтому захват обычно работает; но при смене topology мониторов `GraphicsCaptureItem` инвалидируется → прилетает `on_closed`, и сессию надо пересоздавать. Для spacedesk-подобного сценария это ключевой кейс — обязательно реализовать авто-переподключение.
- Dirty rects отдаются только если драйвер/система их предоставляет; не полагаться на них как на единственный пейсинг.
- Обновление 2.0.0 → 2.0.1 добавило аппаратный энкодер через Media Foundation (`Media_Transcoding`, `Security_Cryptography`) — интересно, но это файловый/потоковый muxer, не то, что нужно для low-latency сети.
- Зависимость от `windows` 0.62.x — если свой код на другой версии `windows`, будет дублирование; выравнивать версии.

### Покрытие официального `windows` crate
- `Graphics_Capture` (WinRT `GraphicsCaptureItem`, `Direct3D11CaptureFrame`, `GraphicsCaptureSession`) — есть.
- `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_Dwm` — есть.
- `Win32_Media_MediaFoundation` — есть, включая **`IMFTransform`** ([docs.rs](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Media/MediaFoundation/struct.IMFTransform.html)), `IMFActivate`, `MFTEnum2`, `ICodecAPI`.
- `Win32_System_WinRT_Direct3D11` (`CreateDirect3D11DeviceFromDXGIDevice`) — есть, обязателен для связки DXGI↔WinRT.
**Вывод:** официальный `windows` crate полностью достаточен; специализированной обёртки над MF-энкодером на crates.io нет (см. §2).

**Рекомендация:** `windows-capture = "2.0.1"` для захвата + `windows = "0.62.2"` для остального Windows API. `scap` не нужен — он лишь оборачивает `windows-capture` и тянет кросс-платформенный балласт.

---

## 2. Кодирование H.264

### 2.1 Что реально существует на crates.io

| crate | версия | дата | лицензия | HW/SW | Принимает D3D11-текстуры | Сложность сборки | вердикт |
|---|---|---|---|---|---|---|---|
| **windows** (`Win32_Media_MediaFoundation`) | 0.62.2 | 2025-10-06 | MIT OR Apache-2.0 | **HW+SW** | ❌ (нужен `NV12`, конверсия вручную/через Video Processor MFT) | Низкая, но **весь `IMFTransform`-код писать самому** | ✅ Единственный «настоящий» путь к HW на Win |
| windows-capture (его `encoder`) | 2.0.1 | 2026-08-08 | MIT | **HW+SW** (MF) | ✅ внутри (`Media_Transcoding` + D3D11) | Низкая | ⚠️ Пишет в файл/`InMemoryRandomAccessStream`, low-latency API наружу не отдаёт |
| mediaway / mediaway-encoder | 0.2.1 | 2026-09-29 | MIT OR Apache-2.0 | **HW**: WMF/NVENC/QSV/AMF, zero-copy `GpuBufferHandle` | ✅ заявлено | Низкая (MSRV 1.96) | ⚠️ **Идеологически ровно то, что нужно** («GPL-free», zero-copy), но явно `0.x`, «not recommended for production», 275 скачиваний |
| vpl-sys | 0.2.1 | 2026-09-29 | MIT OR Apache-2.0 | **HW**: Intel oneVPL / QuickSync | ✅ через VPL D3D11 surface | Низкая (динамическая загрузка oneVPL runtime) | ⚠️ Обёртка над Intel oneVPL (Apache-2.0 SDK) — лицензионно чисто, но крайне новый и малоиспытанный |
| nvidia-video-codec-sdk | 0.4.0 | 2025-09-15 | MIT | **HW**: NVENC | ✅ (D3D11/CUDA interop) | **Высокая**: нужен NV Codec SDK headers + **NVIDIA SDK License** (не open-source) | ⚠️ Обёртка MIT, но сам SDK — проприетарная лицензия NVIDIA; работать только на NVIDIA GPU |
| nvcodec | 0.1.1 | 2024-01-01 | MIT/Apache-2.0 | HW NVENC | ✅ | Высокая (тот же SDK) | ❌ Простаивает, 0.1.x, 2 релиза |
| mini-nvcodec | 0.1.0 | 2026-10-07 | MIT OR Apache-2.0 | HW NVENC | ✅ | Высокая (SDK) | ❌ 1 релиз 4 дня назад, 21 скачивание — не для продакшена |
| nvenc | 0.1.0 | 2026-01-01 | MIT | HW NVENC | ✅ | Высокая (SDK) | ❌ 0.1.0, 1 релиз, 2 тыс. скачиваний |
| **openh264** | **0.9.8** | **2026-08-08** | **BSD-2-Clause** | **SW only** | ❌ (нужен YUV I420) | Средняя: `cc` собирает C++ из исходников + опц. `nasm` | ✅ **Лучший permissive SW-фолбэк.** Лицензионно идеален |
| x264 | 0.5.0 | 2022-12-04 | MIT (обёртка) | SW | ❌ | Высокая (нужен собранный libx264) | 🚨 **БЛОКЕР: внутри GPL-2.0+ libx264.** Плюс заброшен с 2022 |
| ffmpeg-next | 9.0.0 | 2026-08-05 | WTFPL | HW+SW | ❌ | Очень высокая: pkg-config, собранный FFmpeg | ⚠️ Крейт permissive, **но лицензия определяется сборкой FFmpeg**: `--enable-gpl` + x264 = GPL. Даже LGPL-сборка — **LGPL = блокер по условиям задачи** |
| ac-ffmpeg | 0.19.0 | 2025-05-16 | MIT | HW+SW | ❌ | Очень высокая (FFmpeg) | ⚠️ Та же история с LGPL/GPL, что у ffmpeg-next |
| vpx-encode | 0.6.2 | 2022-08-31 | MIT | SW | ❌ | Высокая (libvpx) | ❌ Заброшен (2022), и это **VP8/VP9, не H.264** |
| rav1e | 0.8.1 | 2025-06-16 | BSD-2-Clause | SW | ❌ | Низкая (чистый Rust) | ❌ Отличный, но это **AV1**, а не H.264 |
| amf | 1.0.0 | 2022-02-03 | MIT OR Apache-2.0 | — | — | — | ❌ Это **Action Message Format** (Flash), не AMD AMF |
| amf-rs | 0.1.0 | 2025-07-23 | **GPL-3.0-or-later** | HW AMF | ✅ | Высокая | 🚨 **БЛОКЕР: GPL-3.0-or-later** |
| **mediafoundation-rs, windows-media-foundation, mf-rs, wmf, amd-amf, intel-onevpl, vpl, onevpl** | — | — | — | — | — | — | ❌ **HTTP 404 — этих крейтов на crates.io не существует.** Не выдумывайте их в `Cargo.toml` |

### 2.2 Есть ли поддерживаемый permissive-путь к HARDWARE H.264 без GPL FFmpeg?

**Да, три варианта, по убыванию зрелости:**

1. **Media Foundation H.264 Encoder MFT напрямую через `windows` crate + свой тонкий `unsafe`-слой (рекомендуется для HOST).**
   Проверено по официальной документации [H.264 Video Encoder (MS Learn)](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder):
   - Экспортирует **`IMFTransform` + `ICodecAPI`**; поддерживает Baseline/Main/High.
   - **Использует аппаратный энкодер автоматически:** *«If a certified hardware encoder is present, it will generally be used instead of the inbox system encoder»*. То есть один и тот же код работает и на NVENC, и на QuickSync, и на AMF, и на CPU — **вендор-агностично, без SDK NVIDIA/Intel/AMD.**
   - Лицензия: часть ОС Windows, никаких сторонних лицензий.
   - Low-latency: `CODECAPI_AVLowLatencyMode = VARIANT_TRUE` (slice-encoding вместо multi-frame), `CODECAPI_AVEncCommonRateControlMode` (CBR/`PeakConstrainedVBR` доступны с Win8), `CODECAPI_AVEncVideoForceKeyFrame` для принудительного I-кадра, `CODECAPI_AVEncMPVGOPSize`.
   - **Главная засада:** входные типы — только `NV12`, `I420`, `IYUV`, `YUY2`, `YV12`. RGB/BGRA **не принимается**. Значит нужна конверсия BGRA→NV12: либо на GPU через **Video Processor MFT** (`MFCreateVideoProcessor`, он тоже работает с D3D11 texture), либо compute-шейдером, либо на CPU (дорого).
   - Готовых crate-обёрток нет — `mediafoundation-rs`, `windows-media-foundation`, `mf-rs`, `wmf` **не существуют**. Код придётся написать: `MFStartup` → `MFTEnum2`/`CLSID_CMSH264EncoderMFT` → `SetOutputType` → `SetInputType` → `ProcessInput`/`ProcessOutput` → `MFGetAttributeSize`/`MFGetAttributeUINT32` для length-prefixed NAL. Это ~500–900 строк, разово. Это нормальная цена за низкую задержку и ноль лицензионных рисков.

2. **`mediaway` 0.2.1** — если хочется не писать MF-слой руками. Заявляет zero-copy `GpuBufferHandle`, отсутствие LGPL/GPL, проверенный Windows-слайс «H.264 encode → fMP4 mux/demux → decode». Но статус «early development, not recommended for production» и MSRV 1.96. Разумно как прототип/ускоритель, с готовностью завендорить или переписать.

3. **`vpl-sys` 0.2.1** (Intel oneVPL) — только QuickSync. Лицензионно чисто (Intel oneVPL — Apache-2.0; `vpl-sys` — MIT OR Apache-2.0), но не покрывает NVIDIA/AMD и очень свежий.

**Чего делать НЕ надо:** тащить `ffmpeg-next`/`ac-ffmpeg`. Даже без `--enable-gpl` это LGPL (динамическая линковка), а по условиям задачи LGPL — блокер. Если уж очень нужен FFmpeg — только LGPL-сборка без `--enable-gpl --enable-nonfree`, без x264, без libfdk-aac, и обязательно динамическая линковка `avcodec` с возможностью подмены. Но для HOST'а это лишние 40+ МБ и лишний лицензионный аудит ради того, что MF делает из коробки.

### 2.3 `openh264` — реалистичная производительность 1080p30

Из бенчмарков самого репозитория ([openh264-rs README](https://github.com/ralfbiedert/openh264-rs)) — Ryzen 9 7950X3D, Windows 11, **однопоточно**:

| Сценарий | `encode_1920x1080_from_yuv` | Теоретический потолок 1 потока |
|---|---|---|
| Без `nasm` (по умолчанию, только C++) | **23.7 мс/кадр** | ~42 FPS |
| С `nasm` в `PATH` (собирается автоматически) | **8.2 мс/кадр** | ~122 FPS |

**Вывод:** 1080p30 **укладывается даже без nasm** (23.7 мс < 33.3 мс), но с очень малым запасом — на слабом CPU или при одновременном захвате/сети просадки гарантированы. **`nasm` обязателен** (даёт ~3x). Дополнительно: конверсия BGRA→I420 на CPU сама по себе съедает 0.37 мс/кадр (с `target-cpu=native`), а OpenH264 — чисто софтверный, CPU-нагрузка идёт постоянно.

Лицензия: ядро OpenH264 — **BSD-2-Clause** (Cisco), обёртка — **BSD-2-Clause**. Важная деталь: сборка **из исходников через `cc`** (фича `source`, по умолчанию) требует C++-компилятора (есть в MSVC Build Tools), а фича `libloading` требует отдельно скачанную бинарную библиотеку Cisco. Плюс патенты: Cisco публикует бинарники OpenH264 и платит за патентные отчисления — при сборке **из исходников** этой защиты нет, что для коммерческого продукта стоит проверить у юриста (для MIT-опенсорса практического риска почти нет).

**Рекомендация:** основной путь — **H.264 Encoder MFT (Media Foundation) напрямую через `windows` 0.62.2**; он же автоматически даёт аппаратное кодирование NVENC/QuickSync/AMF без проприетарных SDK. Фолбэк для машин без HW-энкодера и для тестов — **`openh264 = "0.9.8"`** (BSD-2, обязательно `nasm`). `ffmpeg-next`/`x264`/`amf-rs` — не использовать.

---

## 3. Трей-иконка + минимальное окно

| crate | версия | дата | лицензия | вердикт |
|---|---|---|---|---|
| **tray-icon** | **0.26.1** | **2026-10-07** | MIT OR Apache-2.0 | ✅ **Выбор №1.** Официально поддерживается Tauri, Windows/macOS/Linux |
| **muda** | **0.21.2** | **2026-10-08** | Apache-2.0 OR MIT | ✅ Контекстное меню; идёт в комплекте с `tray-icon` как `tray_icon::menu` |
| **winit** | **0.30.13** | **2026-03-02** | Apache-2.0 | ✅ Минимальный event loop, ~1 платформа = 1 зависимость, без GPU-стека |
| tao | 0.37.1 | 2026-09-26 | Apache-2.0 | ✅ Форк winit от Tauri; нужен, если хочется готовая интеграция трея и меню «из коробки» |
| **eframe + egui** | 0.36.2 / 0.36.2 | 2026-09-08 | MIT OR Apache-2.0 | ✅ Самый быстрый способ получить окно настроек. Цена — тянет `wgpu`/`glutin` |
| fltk | 1.5.23 | 2026-05-03 | MIT | ⚠️ Тянет C++ FLTK, ~5 МБ, не-native вид на Windows |
| native-windows-gui | 1.0.13 | **2022-09-05** | MIT | ❌ **Заброшен > 3 лет** |
| **slint** | 1.18.1 | 2026-09-21 | **GPL-3.0-only** (+ royalty-free/paid) | 🚨 **БЛОКЕР: MIT-опции нет** |

### Ключевое ограничение (проверено по README `tray-icon`)
> *«On Windows and the Linux/FreeBSD AppIndicator backend, **an event loop must be running on the thread**.»*
> *«On macOS, an event loop must be running on the main thread so you also need to create the tray icon **on the main thread**.»*

Практически это значит:
- `TrayIconBuilder::new()...build()` нужно создавать **на том же потоке**, где крутится event loop, и **до** входа в цикл (либо через `EventLoopProxy`, чтобы разбудить цикл).
- События трея/меню по умолчанию приходят в глобальные каналы (`TrayIconEvent::receiver()`, `MenuEvent::receiver()`). Для `winit`/`tao` рекомендуется `TrayIconEvent::set_event_handler` + `MenuEvent::set_event_handler` и проброс в `EventLoopProxy` — иначе цикл не проснётся, пока не придёт ввод от окна.
- Значит: **захват/энкод/сеть — на отдельных потоках**, главный поток занят только event loop'ом. `windows-capture::Capture::start` блокирующий → строго в свой поток.
- `muda` на Windows: акселераторы не работают без `TranslateAcceleratorW` в message loop.

### Что даёт минимум кода и минимум бинарника
- **Трей + меню + маленькое окно настроек:** `tray-icon` + `muda` + `winit` + `egui`/`eframe`. Если взять `eframe`, он сам поднимет `winit` и `egui` — но тогда версия `winit` внутри `eframe` должна совпадать с той, что ожидает `tray-icon` (иначе два `winit` в дереве и разные event loop'ы).
- **Самый маленький бинарник и меньше всего «магии»:** `tray-icon` + `muda` + `tao`, а окно настроек — обычный Win32-диалог (или `rfd`/`native-dialog`). `winit` без GPU-бэкенда даёт окно, но рисовать в нём нечем.
- **Практический совет:** не смешивать `eframe` и ручной `winit` event loop. Либо `eframe` + `tray-icon` (проверив совпадение версий `winit`), либо `tao`/`winit` вручную + `egui` через `egui-winit`/`egui-wgpu`. Для «одного маленького окна настроек» дешевле всего `eframe`.

**Рекомендация:** `tray-icon = "0.26.1"` + `muda = "0.21.2"` (меню через `tray_icon::menu`) + `eframe = "0.36.2"` для окна настроек; весь захват/энкод/сеть — в отдельных потоках, трей и окно строго на главном потоке.

---

## 4. mDNS / обнаружение сервисов

| crate | версия | дата | лицензия | Регистрация | Browsing | Нужен Bonjour? | вердикт |
|---|---|---|---|---|---|---|---|
| **mdns-sd** | **0.21.5** | **2026-10-05** | Apache-2.0 OR MIT | ✅ | ✅ | ❌ | ✅ **Выбор №1.** Чистый Rust, без async-рантайма, есть и responder, и querier |
| libmdns | 0.10.1 | 2025-09-06 | MIT | ✅ | ⚠️ ограниченно (в основном responder для Spotify Connect) | ❌ | ⚠️ Заточен под регистрацию, browsing слабый |
| zeroconf | 0.18.0 | 2026-04-07 | **non-standard** | ✅ | ✅ | ❌ | ❌ **Нестандартная лицензия** — не подходит под MIT-проект без ревью |
| ast-dns | — | — | — | — | — | — | ❌ **HTTP 404 — не существует на crates.io** (это низкоуровневая DNS-библиотека в экосистеме Node.js, не Rust-крейт) |

### Детали по `mdns-sd` (проверено по README)
- Явно: *«supports both the client (querier) and the server (responder) uses»*, *«supports macOS, Linux and Windows»*, *«supports IPv4 and IPv6»*, *«works with both sync and async code»*, *«no dependency on any async runtimes»*.
- Реализация: внутренний поток-демон + каналы `flume`. То есть `ServiceDaemon` не блокирует и не требует Tokio.
- Покрытие RFC: probing, conflict resolution (`DnsNameChange`), goodbye packets, known-answer suppression, cache-flush — всё есть. **Не реализованы** unicast responses (RFC 6762 §5.4) и multipacket known-answer suppression для responder'а — для `_andromon._tcp.local` это неважно.
- Регистрация с TXT-записями: `ServiceInfo::new(ty_domain, instance, host, ip, port, properties)` — properties как `HashMap<String,String>` → ровно то, что нужно для `_andromon._tcp.local` с полями вроде `ver=1`, `id=<uuid>`, `name=<host>`, `pk=<pubkey>`.
- **Bonjour на Windows НЕ нужен** — крейт реализует mDNS сам, в user-space, через UDP 5353. Это большое преимущество: не заставляем пользователя ставить Apple Bonjour.

### Windows-специфика mDNS (важно для HOST'а)
1. **UDP 5353 multicast 224.0.0.251 / ff02::fb.** Windows Firewall по умолчанию **блокирует входящий multicast** для приложений без правила. Нужно правило входящего UDP 5353 (см. §7). Без него браузер на планшете хост не найдёт.
2. **Профиль сети.** Если система видит сеть как **Public**, правила для Private-профиля не сработают, и multicast часто блокируется полностью. HOST должен либо требовать Private-профиль, либо создавать правило для всех профилей, либо использовать прямое подключение по IP/QR как основной путь, а mDNS — как удобство.
3. **Несколько сетевых интерфейсов** (Wi-Fi + Ethernet + VPN + Hyper-V vSwitch). mDNS-ответы уходят во все; планшет может получить адрес из недоступной сети (например, из VPN-подсети). **Обязательно** фильтровать/выбирать интерфейс, а в TXT-записи отдавать именно тот IP, который достижим со стороны клиента. Практика: перечислять кандидатов и давать клиенту выбрать, либо рекламировать только Wi-Fi/Ethernet-адреса.
4. **Wi-Fi power save / multicast-to-unicast conversion** на некоторых роутерах ломает mDNS → держать fallback (QR-код с `https://<ip>:<port>` и последнее известное имя хоста).
5. **`mdns-sd` требует прав на bind UDP 5353 с `SO_REUSEADDR`** — обычно нормально, но если Bonjour уже занял порт в exclusive-режиме, возможны конфликты.

**Рекомендация:** `mdns-sd = "0.21.5"` — регистрировать `_andromon._tcp.local` с TXT (`ver`, `id`, `name`, `proto=tls`) и одновременно брутить `_andromon._tcp.local` для обнаружения других хостов. Bonjour не нужен, но правило файрвола UDP 5353 обязательно, а QR-код/IP — обязательный fallback.

---

## 5. Инъекция ввода (SendInput)

### Точный API-путь в `windows` 0.62.2

```rust
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, INPUT_KEYBOARD,
    MOUSEINPUT, KEYBDINPUT, VIRTUAL_KEY,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSE_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    GetSystemMetrics, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
};
```

Фичи `windows`: `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_Foundation`.

**Абсолютное позиционирование в виртуальном рабочем столе (мульти-монитор!):**

```
norm_x = ((x - SM_XVIRTUALSCREEN) * 65535) / (SM_CXVIRTUALSCREEN - 1)
norm_y = ((y - SM_YVIRTUALSCREEN) * 65535) / (SM_CYVIRTUALSCREEN - 1)
flags  = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK
```

Без `MOUSEEVENTF_VIRTUALDESK` координаты нормализуются к **первичному** монитору, и точка на втором/третьем мониторе (в т.ч. с отрицательными координатами при расположении слева/сверху) отобразится неверно. **Это ровно наш кейс**: планшет = конкретный виртуальный монитор.

Также обязательно: `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` — иначе координаты будут в масштабированных «логических» пикселях и промахнутся при масштабе ≠ 100%. У planшет-хоста приём тач-событий → маппинг в координаты **конкретного** монитора: взять его `rcMonitor` из `GetMonitorInfoW` и прибавить локальные координаты.

### Хелпер-крейты

| crate | версия | дата | лицензия | вердикт |
|---|---|---|---|---|
| **enigo** | **0.6.1** | **2025-08-28** | MIT | ✅ Активно поддерживается, но ⚠️ **см. проблему ниже** |
| inputbot | 0.6.0 | **2023-08-17** | MIT | ❌ Заброшен > 3 лет (и это больше про глобальные хуки) |
| winapi-input | — | — | — | ❌ **HTTP 404 — не существует** |

### Возможности `enigo` 0.6.1 (проверено по README + исходникам)
- ✅ **Абсолютное позиционирование:** `enigo.move_mouse(500, 200, Abs)`.
- ✅ **Кнопки мыши:** `enigo.button(Button::Left, Click)`, включая `Back`/`Forward` (`MOUSEEVENTF_XDOWN/XUP`), `ScrollUp/Down/Left/Right`.
- ✅ **Скролл:** `MOUSEEVENTF_WHEEL`/`MOUSEEVENTF_HWHEEL`, есть smooth scroll (дробные дельты, 120 = один щелчок).
- ✅ **Текст/клавиши:** `enigo.text("...")` через `KEYEVENTF_UNICODE`, `key()`, `raw()`.
- ✅ **Физические пиксели:** *«On Windows, mouse coordinates and display size use physical pixels. Enigo temporarily switches the calling thread to per-monitor DPI awareness for those queries, so you do not need to change the process DPI awareness mode.»* — в 0.6.x убрали `set_dpi_awareness()`, DPI-корректность теперь внутренняя. Это **большой плюс**: можно не трогать DPI-режим процесса.
- ✅ Лицензия MIT, MSRV 1.87 (в `main` уже 1.87+; опубликованная 0.6.1 — 1.85).

**🚨 Проблема с мульти-монитором (проверено в исходнике `src/win/win_impl.rs`):**
```rust
let x = (x * 65535 + w / 2 * x.signum()) / w;
let y = (y * 65535 + h / 2 * y.signum()) / h;
// TODO: Check if we should use MOUSEEVENTF_VIRTUALDESK too
(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, x as i32, y as i32)
```
`MOUSEEVENTF_VIRTUALDESK` **не выставляется** — в самом коде стоит `TODO`. Значит абсолютные координаты `enigo` нормализуются к **первичному** монитору, а не к виртуальному рабочему столу.

**Следствие для Andromon:** для маппинга тача на **конкретный виртуальный монитор** (особенно если он не primary или имеет отрицательные координаты) `enigo` в текущем виде **непригоден как есть**. Варианты:
1. Использовать `enigo` только для клавиатуры/кнопок/скролла (там проблемы нет), а мышь двигать своим `SendInput` с `MOUSEEVENTF_VIRTUALDESK` — рекомендуется.
2. Отправить PR в `enigo` (место помечено `TODO`, maintainer'ы активны — README и CHANGES обновлялись в 2025–2026).
3. Обходной путь «относительными» движениями — плохой: зависит от mouse acceleration и накапливает ошибку.

**Рекомендация:** мышь — свой тонкий `SendInput`-слой с `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` и координатами из `GetMonitorInfoW(...).rcMonitor` целевого монитора; `enigo = "0.6.1"` — для клавиатуры, кнопок и скролла (там он корректен и экономит код). Про `enigo` для абсолютной мыши на нескольких мониторах — помнить о `TODO` в исходнике.

---

## 6. Клиент именованных каналов (named pipe)

| crate | версия | дата | лицензия | вердикт |
|---|---|---|---|---|
| **interprocess** | **2.4.5** | **2026-10-10** | 0BSD OR Apache-2.0 | ✅ **Выбор №1** для sync и для Tokio. Активно живёт |
| tokio (`net::windows::named_pipe`) | 1.53.2 | 2026-10-03 | MIT | ✅ Лучший выбор, если проект уже async |
| named_pipe | 0.4.1 | **2019-04-06** | MIT OR Apache-2.0 | ❌ **Заброшен ~7 лет.** Не использовать |
| winpipe | 0.1.1 | 2024-10-16 | MIT OR Apache-2.0 | ❌ 2 релиза, 0.1.x, ~16 тыс. скачиваний — нишевый |
| `std::fs::File` | — | — | — | ⚠️ `File::open(r"\\.\pipe\name")` **работает**, но таймаутов и message-режима нет |

### Разбор

**`std::fs::File::open(r"\\.\pipe\andromon-ipc")` — да, работает.** Windows-именованные каналы доступны через обычный `CreateFileW`, а `std::fs` на Windows — это Win32 `CreateFileW`. Ограничения:
- Канал открывается в **byte-режиме** (не message), эксклюзивный доступ.
- **Нет таймаута ожидания сервера.** Если сервер не создал канал, `File::open` по умолчанию блокируется/ждёт (поведение `CreateFileW` без `FILE_FLAG_OVERLAPPED`). Для HOST'а, который сам создаёт сервер, это не критично, но для клиента, переподключающегося к сервису, — критично.
- Нельзя задать `PIPE_READMODE_MESSAGE`/`SECURITY_ATTRIBUTES`/импersonation. Для local-only IPC в рамках одной машины и одного пользователя это ок.
- Чтение/запись — обычные `Read`/`Write`, **но нет таймаута на чтение**: блокирующий `read` может висеть вечно, если сервер умер, не закрыв пайп. Лечится отдельным потоком + `CancelSynchronousIo` или переходом на overlapped/async.

**`interprocess` 2.4.5 — лучший баланс.** Читал README: заявляет *«maintenance-passive»*, поддерживает Windows на уровне *«Explicit support»* (CI на Windows, все тесты проходят), flagship-фича — `local_socket`, а `os::windows::named_pipe` доступен отдельно. Есть интеграция с Tokio фичей `tokio`. Лицензия **0BSD OR Apache-2.0** — 0BSD это permissive, эквивалент public-domain, полностью совместим с MIT.

**`tokio::net::windows::named_pipe` — лучший для request/response с таймаутами.** Даёт `NamedPipeClient::connect()` (не блокирует навечно), `NamedPipeServer`, и главное — всё это в async-контексте, где `tokio::time::timeout(dur, conn.read_exact(&mut hdr))` решает проблему зависшего чтения штатно.

**Схема для request/response с таймаутами (рекомендуемая):**
- Формат: 4-байтовый LE length-prefix + `serde_json`/bincode payload, request содержит `id`, ответ эхо-повторяет `id`.
- Server: `tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(r"\\.\pipe\andromon-ipc")` — `first_pipe_instance(true)` даёт **естественный single-instance guard** (§7).
- Client: `tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut buf))`.
- Для привилегированных операций (инъекция ввода, правило файрвола) канал должен быть **per-user**: `ServerOptions::new().create_with_security_attributes_raw(...)` с DACL только для текущего пользователя/SYSTEM, иначе любой локальный процесс сможет инжектить ввод в сессию пользователя. Это реальная дыра безопасности — не забыть.

**Рекомендация:** `tokio = { version = "1.53", features = ["net", "time", "rt-multi-thread", "io-util"] }` + `tokio::net::windows::named_pipe` для всех IPC (даёт connect-timeout и read-timeout бесплатно); `interprocess = "2.4.5"` — если сознательно не хочется async. `named_pipe` не использовать.

---

## 7. Разное

| crate | версия | дата | лицензия | вердикт |
|---|---|---|---|---|
| fast_qr | 0.14.0 | 2026-09-01 | MIT | ✅ Быстрее, современнее |
| qrcode | 0.14.1 | 2024-07-05 | MIT OR Apache-2.0 | ✅ Классика, живой, но обновлялся в 2024 |
| windows_firewall | 0.8.3 | 2026-08-17 | MIT/Apache-2.0 | ✅ Готовая обёртка над `INetFwPolicy2` — экономит COM-код |
| single-instance | 0.3.3 | **2021-12-16** | MIT | ❌ **Заброшен ~5 лет** |
| auto-launch | 0.6.0 | 2026-01-10 | MIT | ✅ Работает, но простой (реестр `Run`) |
| winreg | 0.56.0 | 2026-03-14 | MIT | ✅ Альтернатива `auto-launch`: полный доступ к `HKCU\...\Run` |
| rustls | 0.23.45 | 2026-09-14 | Apache-2.0 OR ISC OR MIT | ✅ Де-факто стандарт TLS в Rust, permissive |
| rcgen | 0.14.10 | 2026-08-28 | MIT OR Apache-2.0 | ✅ Генерация self-signed сертификатов |
| display-info | 0.5.9 | 2026-03-22 | Apache-2.0 | ✅ Список мониторов + rect'ы, но тонкая обёртка |
| wmi | 0.18.4 | 2026-03-27 | MIT OR Apache-2.0 | ➖ Для мониторов **избыточен**; WMI медленный и не отдаёт `rcMonitor` напрямую |
| winapi | 0.3.9 | **2020-06-26** | MIT/Apache-2.0 | ❌ **Устаревшая ветка** (архивирована); использовать `windows`/`windows-sys` |

### QR-код
- `qrcode = "0.14.1"` (2024-07-05, MIT OR Apache-2.0) — зрелый, стабильный API (`QrCode::new(data)`, рендер в `image::ImageBuffer`).
- `fast_qr = "0.14.0"` (2026-09-01, MIT) — быстрее и генерирует SVG/PNG из коробки.
**Рекомендация:** `fast_qr = "0.14.0"` для QR с адресом подключения (быстрее, свежее, MIT без вариантов); `qrcode` — если нужен рендер через `image`/`svg` в уже существующем пайплайне.

### Манипуляция правилами Windows Firewall
`INetFwPolicy2` через COM — рабочий путь, но писать его руками многословно (`CoCreateInstance(CLSID_NetFwPolicy2)`, `INetFwRules`, `INetFwRule`, `put_Name/put_Direction/put_Protocol/put_LocalPorts/put_Enabled/put_Profiles`). Есть готовая обёртка:

**`windows_firewall = "0.8.3"`** (2026-08-17, MIT/Apache-2.0, MSRV 1.88) — читал README:
```rust
use windows_firewall::{FirewallRule, Action, Direction, Protocol};
let rule = FirewallRule::builder()
    .name("Andromon Host")
    .action(Action::Allow).direction(Direction::In).enabled(true)
    .protocol(Protocol::Tcp).local_ports([8443])
    .build();
rule.add()?;
```
Есть `add_rule`/`remove_rule`/`rule_exists`/`update_rule`/`list_rules`/`get_firewall_state(Profile)`. Поддерживает протоколы, порты, приложения, профили, ICMP, edge traversal.

**Важно:** создание правила требует **прав администратора**. HOST должен либо запрашивать elevation один раз (manifest `requireAdministrator` — плохо для трей-приложения), либо запускать отдельный elevated helper через named pipe (хорошая архитектура: трей — unprivileged, helper — elevated, общение по пайпу из §6, с DACL). Альтернатива без elevation: правило создаётся один раз при первом запуске с запросом UAC, далее трей работает от обычного пользователя.

Дополнительно понадобятся **два** правила: входящий TCP на порт стрима и входящий UDP 5353 для mDNS (§4).

**Рекомендация:** `windows_firewall = "0.8.3"` — вместо ручного `INetFwPolicy2`; создание правил выполнять в elevated helper'е, а не в трей-процессе.

### Single-instance guard
`single-instance = "0.3.3"` — **заброшен с декабря 2021 (~5 лет).** Не тащить.
Лучший вариант **без единой дополнительной зависимости**: `ServerOptions::new().first_pipe_instance(true)` при создании именованного канала — если канал уже существует, `create()` вернёт `ERROR_ACCESS_DENIED`/`ERROR_PIPE_BUSY`, что и есть надёжный признак «уже запущено». Побочный бонус: вторую копию можно превратить в «передать команду первой копии и выйти» — то есть second-instance activation бесплатно.
Альтернатива: `CreateMutexW` + `GetLastError() == ERROR_ALREADY_EXISTS`.

### Autostart
- `auto-launch = "0.6.0"` (2026-01-10, MIT) — простой API, но по сути пишет в `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- `winreg = "0.56.0"` (2026-03-14, MIT) — тот же результат, но полный контроль (можно писать в `Run`, использовать `Task Scheduler`-совместимые пути, убирать запись при деинсталляции).
**Рекомендация:** `auto-launch = "0.6.0"` для скорости разработки; `winreg = "0.56.0"` — если нужен контроль над записью (например, запуск с `--tray` или elevated-задачей).

### TLS: `rustls` + `rcgen`
- `rustls = "0.23.45"` (2026-09-14, **Apache-2.0 OR ISC OR MIT**) — permissive, чистый Rust, без OpenSSL. Провайдер по умолчанию — `aws-lc-rs`; если не хочется C-зависимости, взять фичу `ring` (обе permissive).
- `rcgen = "0.14.10"` (2026-08-28, MIT OR Apache-2.0) — генерация self-signed сертификата на лету: `CertificateParams` (CN, SAN с IP-адресами), `KeyPair::generate()` (ECDSA P-256), `params.self_signed(&key_pair)`. Для клиента (планшета/браузера) self-signed = предупреждение о сертификате, поэтому:
  - либо QR отдаёт HTTP для первичного пейринга, а дальше — TOFU + PIN-код;
  - либо сертификат подписывается локальным CA (`rcgen` умеет `params.signed_by(&key, &issuer)`) и CA-сертификат распространяется при пейринге.
  - **Обязательно:** `SAN` должен содержать IP хоста (`SanType::IpAddress`), а сертификат — перевыпускаться при смене IP/имени, иначе браузер будет ругаться сильнее.
**Рекомендация:** `rustls = "0.23.45"` (с фичей `ring`, чтобы не тянуть `aws-lc-rs`/cmake) + `rcgen = "0.14.10"` для self-signed; само сообщение/пейринг защищать PIN-кодом и отпечатком сертификата, а не полагаться только на TLS.

### Список мониторов и их прямоугольники
Три взаимозаменяемых пути:

1. **`windows-capture::monitor::Monitor`** (уже в дереве!) — `Monitor::enumerate()`, `primary()`, `from_index()`, `name()`, `device_name()`, `width()`, `height()`. Хватает для выбора монитора-цели. Но **`rcMonitor`/координат и DPI наружу не отдаёт** — `Monitor` держит только `HMONITOR`.
2. **`windows` crate напрямую** — для координат это правильный путь:
   ```rust
   use windows::Win32::Graphics::Gdi::{
       EnumDisplayMonitors, GetMonitorInfoW, MONITORINFOEXW, MONITORINFO,
       HDC, HMONITOR, LPARAM, RECT,
   };
   use windows::Win32::Foundation::{BOOL, TRUE};
   ```
   `EnumDisplayMonitors(None, None, Some(callback), LPARAM(&mut vec as *mut _ as isize))`; в колбэке `GetMonitorInfoW(hmonitor, &mut mi.MonitorInfo)`, приводить к `MONITORINFOEXW` для `szDevice` (`\\.\DISPLAY1`). Поле `mi.MonitorInfo.rcMonitor: RECT` — тот самый виртуально-десктопный прямоугольник для `MOUSEEVENTF_VIRTUALDESK` (§5), `rcWork` — рабочая область (без таскбара). Флаг `MONITORINFOF_PRIMARY` — признак primary.
   Для DPI: `GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)`.
3. **`display-info = "0.5.9"`** (2026-03-22, Apache-2.0) — кросс-платформенная обёртка над тем же, но `0.x`; удобна для UI, для координат всё равно потребуется `windows`.

**Рекомендация:** для UI-выбора монитора — `Monitor::enumerate()` из `windows-capture` (ноль новых зависимостей); для получения `rcMonitor`/`rcWork`/DPI и корректного маппинга тача — `EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor` напрямую из `windows` 0.62.2. `display-info` и `wmi` не нужны. `winapi` 0.3.9 (2020) не использовать.

---

## 8. Что должно быть установлено на машине разработчика

### Обязательный минимум

| Компонент | Зачем | Команда |
|---|---|---|
| **rustup** (stable, MSVC) | Тулчейн | `winget install --id Rustlang.Rustup -e` |
| Тулчейн `stable-x86_64-pc-windows-msvc` (default) | Линковка под MSVC | `rustup default stable-msvc` или `rustup toolchain install stable-x86_64-pc-windows-msvc` |
| **MSVC v143 C++ build tools (x64/x86)** | `link.exe`, `lib.exe`, CRT | `winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.Windows11SDK.22621 --addProductLang En-us"` |
| **Windows 11 SDK** | Import-библиотеки Win32/WinRT | Обычно идёт с компонентом выше; иначе `winget search --source winget --id Microsoft.WindowsSDK.` → `winget install --source winget --id Microsoft.WindowsSDK.10.0.26100` |
| **`nasm`** | 3x ускорение OpenH264 (если используем SW-фолбэк) | `winget install --id NASM.NASM -e` |

**Точные команды (по официальному [rustup: MSVC prerequisites](https://rust-lang.github.io/rustup/installation/windows-msvc.html)):**

```powershell
# 1) rustup + MSVC-тулчейн
winget install --id Rustlang.Rustup -e
rustup default stable-msvc

# 2) Build Tools (если не хочется полной VS)
winget install --id Microsoft.VisualStudio.2022.BuildTools --source winget --force `
  --override "--add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.VC.Tools.ARM64 --add Microsoft.VisualStudio.Component.Windows11SDK.22621 --addProductLang En-us"

# 3) Если Windows SDK не встал автоматически
winget search --source winget --id Microsoft.WindowsSDK.
winget install --source winget --id Microsoft.WindowsSDK.10.0.26100

# 4) nasm (только если собираете openh264 из исходников)
winget install --id NASM.NASM -e
```

Альтернатива через установщик VS: вкладка **«Individual components»** → достаточно двух:
- **MSVC v143 — VS 2022 C++ x64/x86 build tools (Latest)**
- **Windows 11 SDK (10.0.22621.0)**

Важно: `rustup-init` сам может предложить автоматически поставить предпосылки, но он ставит **Visual Studio Community**, которая бесплатна только для частных лиц, академического и опенсорсного использования — для проприетарной корпоративной разработки нужна другая редакция или Build Tools.

### Что нужно дополнительно из-за специфики проекта

| Компонент | Зачем |
|---|---|
| **CMake + Ninja** | Только если собирать `aws-lc-rs` (дефолтный крипто-провайдер `rustls`). **Обход:** `rustls` с `default-features = false, features = ["ring"]` — `ring` собирается через `cc` и cmake не требует |
| **LLVM/Clang** | Не нужен при MSVC-тулчейне. `bindgen` (если появится) потребует `libclang` |
| **Windows SDK 10.0.26100** | Для `windows` 0.62.x достаточно 10.0.22621, но 26100 покрывает новые Win11 API (в т.ч. актуальные `Graphics_Capture`) |
| **`cargo-wix` или `Inno Setup` / `WiX`** | Инсталлятор (для правила файрвола и автозапуска нужен нормальный setup) |
| **`cargo-audit` / `cargo-deny`** | **Критично для этого проекта:** `cargo deny check licenses` в CI, чтобы GPL/LGPL-зависимость не просочилась транзитивно (особенно через FFmpeg/`openh264-sys`/`amf-rs`) |

**Рекомендуемая конфигурация `cargo-deny` (фрагмент):**
```toml
[licenses]
allow = ["MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause",
         "BSD-3-Clause", "ISC", "Zlib", "0BSD", "Unlicense", "WTFPL"]
deny = ["GPL-2.0", "GPL-2.0-only", "GPL-2.0-or-later", "GPL-3.0", "GPL-3.0-only",
        "GPL-3.0-or-later", "LGPL-2.0", "LGPL-2.1", "LGPL-3.0", "AGPL-3.0"]
```

**Рекомендация:** `rustup default stable-msvc` + Build Tools с компонентами `VC.Tools.x86.x64` и `Windows11SDK.22621` — этого достаточно для всего стека из §«Стек-рекомендация»; `nasm` обязателен только при использовании `openh264`, а `cmake` не нужен, если `rustls` собирается с `ring`. Обязательно добавить `cargo-deny` с запретом GPL/LGPL в CI.

---

## Стек-рекомендация

```toml
[package]
name = "andromon-host"
version = "0.1.0"
edition = "2024"
rust-version = "1.87"          # ограничение снизу задаёт enigo 0.6.1

[dependencies]
# --- Захват экрана ---
windows-capture = "2.0.1"      # Windows.Graphics.Capture/DXGI, выбор монитора, dirty regions, D3D11-текстура без копии
windows = { version = "0.62.2", features = [
    "Foundation",
    "Graphics_Capture",                        # WinRT GraphicsCaptureItem / Direct3D11CaptureFrame
    "Graphics_DirectX_Direct3D11",             # IDirect3DSurface
    "Media_MediaProperties",
    "Media_Transcoding",
    "Win32_Foundation",
    "Win32_Graphics_Direct3D11",               # ID3D11Texture2D / device / context
    "Win32_Graphics_Dxgi",
    "Win32_Graphics_Dxgi_Common",
    "Win32_Graphics_Gdi",                      # EnumDisplayMonitors / GetMonitorInfoW / GetDpiForMonitor
    "Win32_Media_MediaFoundation",             # IMFTransform / ICodecAPI / H.264 Encoder MFT (HW: NVENC/QSV/AMF)
    "Win32_NetworkManagement_WindowsFirewall", # INetFwPolicy2 (если не брать windows_firewall)
    "Win32_Security",
    "Win32_Storage_FileSystem",                # CreateFileW для named pipe
    "Win32_System_Com",
    "Win32_System_LibraryLoader",
    "Win32_System_Pipes",
    "Win32_System_WinRT_Direct3D11",           # CreateDirect3D11DeviceFromDXGIDevice
    "Win32_UI_HiDpi",
    "Win32_UI_Input_KeyboardAndMouse",         # SendInput + MOUSEEVENTF_*
    "Win32_UI_WindowsAndMessaging",
] }

# --- Кодирование H.264 ---
mediaway-encoder = "0.2.1"     # ОПЦИОНАЛЬНО: готовая zero-copy HW-обёртка (WMF/VPL/NVENC), но 0.x — вводить после прототипа
openh264 = "0.9.8"             # BSD-2 SW-фолбэк для машин без HW-энкодера; ОБЯЗАТЕЛЬНО поставить nasm

# --- Трей, меню, окно настроек ---
tray-icon = "0.26.1"           # трей; Windows: требует работающего event loop на том же потоке
muda = "0.21.2"                # контекстное меню (доступно и как tray_icon::menu)
eframe = "0.36.2"              # окно настроек + egui; тянет winit — следить за совпадением версии winit

# --- Обнаружение сервиса ---
mdns-sd = "0.21.5"             # регистрация + browse _andromon._tcp.local, чистый Rust, Bonjour не нужен

# --- Инъекция ввода ---
enigo = { version = "0.6.1", default-features = false }  # клавиатура/кнопки/скролл; DPI-корректность внутри
# мышь двигаем своим SendInput с MOUSEEVENTF_VIRTUALDESK — в enigo этого флага нет (TODO в исходнике)

# --- IPC ---
tokio = { version = "1.53.2", features = ["rt-multi-thread", "net", "time", "io-util", "sync"] }  # named pipe с connect/read-таймаутами
# single-instance НЕ нужен: first_pipe_instance(true) на сервере канала даёт guard бесплатно

# --- Сеть/TLS ---
rustls = { version = "0.23.45", default-features = false, features = ["ring", "std", "logging"] }  # без cmake/aws-lc-rs
rcgen = "0.14.10"              # self-signed сертификат с SanType::IpAddress, перевыпуск при смене IP

# --- Разное ---
fast_qr = "0.14.0"             # QR с адресом подключения (быстрее qrcode, MIT без вариантов)
windows_firewall = "0.8.3"     # правила файрвола через INetFwPolicy2 без ручного COM (нужен elevation)
auto-launch = "0.6.0"          # автозапуск через HKCU\...\Run
serde = { version = "1", features = ["derive"] }
serde_json = "1.0"             # протокол IPC/control-канала
thiserror = "2.0"              # типизированные ошибки
anyhow = "1.0"                 # ошибки в main/bin-слое
tracing = "0.1"                # структурированные логи
tracing-subscriber = "0.3"
parking_lot = "0.12"           # быстрые локи в горячем пути захвата

[dev-dependencies]
criterion = "0.5"              # бенчмарки латентности захват→энкод

[target.'cfg(windows)'.build-dependencies]
# cc приезжает транзитивно с openh264-sys2; nasm подхватывается из PATH
```

**Обязательно НЕ добавлять (и запретить в CI через `cargo-deny`):**
`x264` (GPL внутри), `ffmpeg-next` / `ac-ffmpeg` (LGPL/GPL-сборка FFmpeg), `amf-rs` (GPL-3.0-or-later), `slint` (нет MIT-опции), `zeroconf` (нестандартная лицензия), `single-instance` (заброшен 2021), `named_pipe` (заброшен 2019), `native-windows-gui` (заброшен 2022), `inputbot` (заброшен 2023), `winapi` 0.3.x (архивная ветка), `vpx-encode` (заброшен 2022, и это не H.264), `nvidia-video-codec-sdk`/`nvcodec`/`nvenc`/`mini-nvcodec` (требуют проприетарный NVIDIA SDK и не нужны — MF берёт NVENC сам), `wmi` (избыточен), `pdf`/`rav1e` (AV1, не H.264).

---

## Итоговая архитектурная заметка

Три места, где стек-рекомендация расходится с «наивным» выбором, и это стоит зафиксировать в дизайне:

1. **H.264 через Media Foundation, а не через FFmpeg.** MF H.264 Encoder MFT сам выбирает сертифицированный аппаратный энкодер (NVENC/QuickSync/AMF) — это даёт HW-ускорение без SDK NVIDIA/Intel/AMD и без единой строки GPL/LGPL. Цена — ~500–900 строк `unsafe`-обвязки над `IMFTransform`/`ICodecAPI` и обязательная конверсия BGRA→NV12 (Video Processor MFT на GPU). Это всё равно дешевле, чем 40 МБ FFmpeg и лицензионный аудит.
2. **Мышь — своим `SendInput`, а не `enigo`.** В `enigo` 0.6.1 нет `MOUSEEVENTF_VIRTUALDESK` (в исходнике стоит `TODO`), поэтому абсолютные координаты нормализуются к первичному монитору. Для тач-маппинга на конкретный виртуальный монитор это неверно. `enigo` остаётся полезен для клавиатуры/кнопок/скролла.
3. **Single-instance и second-instance-activation — через `first_pipe_instance(true)`.** Не нужен ни `single-instance` (заброшен), ни `CreateMutexW`. Второй запуск получает отказ на создании канала и по существующему каналу передаёт аргументы первой копии.
