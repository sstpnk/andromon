<!--
Рабочий материал (research artifact). Собран автоматическим разбором исходников BetterCast
по состоянию на 2026-10-11, ветка main. Не является частью спецификации andromon:
нормативные решения зафиксированы в docs/architecture/ARCHITECTURE.md и docs/protocol/PROTOCOL.md.
Ссылки на файлы BetterCast оставлены как доказательства — они относятся к чужому репозиторию.
-->

# BetterCast — инженерные выводы для нового проекта

Источник: https://github.com/StephenLovino/BetterCast (GPLv3, Swift/Kotlin). Ниже — только факты,
константы и решения (код не копируется). Для каждого неочевидного утверждения указан файл-источник.

Обозначения путей (сокращённо):
- `Sender/…` = `Sources/BetterCastSender/…`
- `AND/…` = `Sources/BetterCastReceiverAndroid/app/src/main/java/com/bettercast/receiver/…`
- `gradle` = `Sources/BetterCastReceiverAndroid/app/build.gradle.kts`

---

## 1. Транспорт и протокол

**Порты и роли**
- TCP `51820` — основной поток видео+аудио (все приёмники слушают его; Windows/Linux/Android-отправители
  не парсят SRV-записи mDNS и полагаются на константу). `Sender/Constants.swift`
- UDP `51821` — «chunked frame delivery». `Sender/Constants.swift`
- TCP `51822` + сервис `_bettercast-sender._tcp` — порт, который слушает **отправитель** для invite-подключений
  от iOS-приёмников; отдельный от 51820, чтобы не конфликтовать с собственным listener'ом (режим «и отправитель, и приёмник»). `Sender/Constants.swift`
- `51823` — локальный порт для `adb forward tcp:51823 tcp:51820`; **обязан** отличаться от 51820, иначе
  `adb forward` не биндится и sender-соединение заворачивается в собственный приёмник на Mac. `Sender/Constants.swift`
- `51824` — loopback-порт USB-туннеля к iOS (тот же приём: по одному порту на транспорт, чтобы телефон и iPhone
  могли быть подключены одновременно). `Sender/Constants.swift`
- ⚠️ Фактическая несогласованность: Android-приёмник создаёт `UdpClient(port)`, где `port` — это порт,
  который вернул `TcpClient.startListening()` (51820), а `UdpClient.DEFAULT_PORT = 51820`. То есть UDP живёт
  на том же номере, что TCP, вопреки `udpPort = 51821`. `AND/viewmodel/ReceiverViewModel.kt`, `AND/network/UdpClient.kt`

**Формат кадра на TCP (видео и аудио)**
- Внешний слой: `[4 байта BE length][payload]`. `AND/network/TcpClient.kt`
- Payload: `[1 байт type][data]`, где `0x01` = video, `0x02` = audio. Если type-байта нет — считать видео
  (обратная совместимость со старыми отправителями). `AND/network/TcpClient.kt`
- Видео-payload (megapacket): `[8 байт PTS][4 байта BE NALU length][NALU]…`, NALU могут идти пачкой
  (SPS/PPS + картинка в одном кадре на keyframe). `Sender/VideoEncoder.swift`, `AND/sender/VideoEncoder.kt`
- **Порядок байт разный**: PTS — little-endian (наносекунды, `ptsUs * 1000`), длины NALU — big-endian.
  Приёмник читает PTS как `ByteOrder.LITTLE_ENDIAN`. `AND/video/VideoDecoder.kt`, `AND/sender/VideoEncoder.kt`
- Санити-лимиты чтения: длина кадра `<= 0 || > 10_000_000` → кадр пропускается; длина input-события
  `> 100_000` → пропускается. `AND/network/TcpClient.kt`, `AND/sender/TcpSender.kt`

**Формат UDP-фрагментации**
- Заголовок 8 байт, big-endian: `[4 байта frameId][2 байта chunkId][2 байта totalChunks][payload]`.
  `AND/network/UdpClient.kt`
- Сборка: карта `frameId → chunks`, кадр готов при `chunks.size == totalChunks`, чанки склеиваются по
  возрастанию `chunkId`. `AND/network/UdpClient.kt`
- Мусор чистится: `STALE_FRAME_TIMEOUT_MS = 500` мс; проход очистки — каждые `CLEANUP_INTERVAL = 100`
  собранных кадров. `AND/network/UdpClient.kt`
- Детект пропуска: `frameId - lastDecodedFrameId > 1 && < 1000` → `onGapDetected` → запрос keyframe.
  `AND/network/UdpClient.kt`
- Размер датаграммы: буфер `MAX_PACKET_SIZE = 65535`, значит payload чанка ≤ 65527 байт (приёмник
  не задаёт меньший размер — размер чанка выбирает отправитель). `AND/network/UdpClient.kt`
- UDP-сокет создаётся несвязанным, затем `reuseAddress = true`, только потом `bind()` — порядок важен.
  `AND/network/UdpClient.kt`

**Input-события (обратный канал)**
- JSON в UTF-8, обрамлённый `[4 байта BE length]`; формат **одинаков** для TCP и UDP.
  `AND/network/TcpClient.kt`, `AND/network/UdpClient.kt`
- Критичные типы (LMB/RMB down/up, key down/up, command) отправляются **3 раза** (`repeatCount = 3`),
  остальные — 1 раз. `AND/network/TcpClient.kt`, `AND/input/InputEvent.kt`
- Heartbeat: TCP — каждые `HEARTBEAT_INTERVAL_MS = 500` мс; UDP — каждые `5_000` мс.
  `AND/network/TcpClient.kt`, `AND/network/UdpClient.kt`

**Сокеты, keepalive, backpressure**
- Приёмник на accept: `tcpNoDelay = true`, `keepAlive = true`, `receiveBufferSize = 524288` (512 КБ под
  видео), `sendBufferSize = 65536` (64 КБ под input-события). `AND/network/TcpClient.kt`
- Android-отправитель зеркален: `sendBufferSize = 524288`, `receiveBufferSize = 65536`.
  `AND/sender/TcpSender.kt`
- **Happy Eyeballs**: один `NWConnection` на Mac открывает несколько TCP-соединений (link-local IPv6,
  global IPv6, IPv4) и оставляет быстрейшее. Приёмник игнорирует второй accept, пришедший в течение
  `DUPLICATE_ACCEPT_WINDOW_MS = 1_500` мс после живого соединения — иначе «лишний» вытеснял выбранное
  и Mac получал «connection reset by peer». `AND/network/TcpClient.kt`
- Очереди отправки: `Channel<ByteArray>(Channel.BUFFERED)` + `trySend`; TCP-цикл пишет последовательно и
  `flush()` после каждого пакета (backpressure — через буфер канала, без явного лимита).
  `AND/network/TcpClient.kt`, `AND/network/UdpClient.kt`
- **Главный приём backpressure (sender-side)**: отбрасывание кадров происходит **до** энкодера, а не после.
  Если `sendsInFlight >= 2` и это не запрошенный keyframe — кадр не кодируется вообще
  (`adaptDrops++`). Отбросить уже закодированный кадр нельзя: рвётся reference chain H.264 и картинка
  «пикселизуется до следующего keyframe». `Sender/VideoEncoder.swift`
- Keyframe-запросы проходят этот гейт всегда. `Sender/VideoEncoder.swift`

**Реконнект**
- `ServerSocket` приёмника остаётся открытым при обрыве клиента: `CONNECTED → LISTENING` + текст ошибки.
  `AND/network/TcpClient.kt`
- UI-состояние `RECONNECTING` показывается только `RECONNECT_GRACE_MS = 6_000` мс, затем возврат к списку
  устройств (иначе пользователь «застревает» на экране без списка и без управления).
  `AND/viewmodel/ReceiverViewModel.kt`
- UDP: адрес отправителя запоминается из первого принятого пакета; при смене адреса/порта — перезапуск
  heartbeat и send-loop. `AND/network/UdpClient.kt`

---

## 2. Видео-конвейер

**Параметры энкодера Mac (defaults)**
- Битрейт по умолчанию `20_000_000` (20 Мбит/с), `expectedFPS = 120`, `keyframeIntervalSeconds = 10.0`,
  `rateLimitWindow = 1.0` с, кодек H.264 (HEVC — опция). `Sender/VideoEncoder.swift`
- Профили: `kVTProfileLevel_H264_High_AutoLevel` / `kVTProfileLevel_HEVC_Main_AutoLevel`.
  `Sender/VideoEncoder.swift`
- `RealTime = true`, `AllowFrameReordering = false`, `MaxFrameDelayCount = 1` (эмитить кадр сразу,
  без rate-control lookahead), `ExpectedFrameRate = expectedFPS`. `Sender/VideoEncoder.swift`
- `MaxKeyFrameInterval = keyframeIntervalSeconds * expectedFPS`; `MaxKeyFrameIntervalDuration = keyframeIntervalSeconds`.
  `Sender/VideoEncoder.swift`
- `DataRateLimits` считается в **байтах на окно**: `bytes = (bitrate / 8) * burstMultiplier * rateLimitWindow`;
  `burstMultiplier = 1.5` по умолчанию (настраиваемо, «Smooth Motion»). Окно: P2P 0.1 с (против AWDL
  buffer bloat), infrastructure 1.0 с. `Sender/VideoEncoder.swift`
- Без `DataRateLimits` VideoToolbox пробивает цель: 20 Мбит/с → измерено 54 Мбит/с, 50 → 124 Мбит/с (то есть
  лаг через роутер). `Sender/VideoEncoder.swift`

**Throttle принудительных keyframe**
- `keyframeThrottleInterval = max(0.3, keyframeIntervalSeconds / 3.0)` → 3.33 с при интервале 10 с.
  Запрос внутри окна **отбрасывается** (не ставится в очередь). `Sender/VideoEncoder.swift`

**Адаптивный битрейт (инженерно самое ценное)**
- Cut ≈ ×0.7 при перенасыщении (в логах: 100 → 70 → 49 …), восстановление шагами ~+10.
  `Sender/VideoEncoder.swift`
- Запоминается `adaptCeiling` — битрейт, на котором в прошлый раз начались дропы; восстановление
  останавливается чуть ниже него (иначе наблюдался вечный пилообразный цикл 100→70→49→59→71→81→56→39).
  `Sender/VideoEncoder.swift`
- `lastAdaptDropRatio` — если очередной cut не уменьшает долю дропов (нехватка эфирного времени), контроллер
  перестаёт резать (`adaptHolding`), вместо разрушительного компаундинга. `Sender/VideoEncoder.swift`
- `adaptCleanWindows` — после череды «чистых» окон потолок ослабляется (ссылка улучшилась — верни полосу).
  `Sender/VideoEncoder.swift`
- `consecutiveDrops` различает изолированный столл (лечится keyframe-ресaйнгом) и «blackout» (keyframe'ы
  делают хуже). `Sender/VideoEncoder.swift`
- Разделение бюджета радио: `smoothedBps` (экспоненциальное сглаживание по 1 Гц статистике) делит полосу
  между несколькими пайплайнами по факту расхода, а не поровну (простаивающий iPhone резервировал половину).
  `Sender/VideoEncoder.swift`
- Статистика: возраст кадра = захват → emit, 1 Гц; `bps`, fps, средний возраст.
  `Sender/VideoEncoder.swift`

**Поток данных и размеры**
- Отправитель: `SCStreamConfiguration.width/height` задаются явно, `minimumFrameInterval = 1/captureFPS`,
  `queueDepth = 8` при fps > 60, иначе `4` (меньше буферизации = меньше задержки). `Sender/ScreenRecorder.swift`
- **Размер берётся из SPS, а не из константы**: фиксированные 1920×1080 в `MediaFormat.createVideoFormat`
  ломали всё, что больше (1440p/4K у Windows-отправителя — «чёрный экран»). `AND/video/SpsParser.kt`
- `SpsParser` (H.264): снимает emulation-prevention (`00 00 03` → `00 00`), читает exp-Golomb, учитывает
  `chroma_format_idc` (профили 100/110/122/244/44/83/86/118/128/138/139/134/135 → доп. поля) и формулу
  кропа: `width = (pic_width_in_mbs_minus1+1)*16 - cropUnitX*(cropLeft+cropRight)`,
  `height = (2-frame_mbs_only_flag)*(pic_height_in_map_units_minus1+1)*16 - cropUnitY*(cropTop+cropBottom)`,
  где `cropUnitX/Y` зависят от `chroma_format_idc` и `frame_mbs_only_flag`; валидация 16..16384, иначе `null`
  (фолбэк на 1920×1080). `AND/video/SpsParser.kt`
- HEVC: SPS другой структуры — размер не парсится, берётся последний известный, а реальный размер читается
  из `outputFormat`; **предпочитать crop-прямоугольник**, т.к. `KEY_WIDTH/HEIGHT` — выровненные по макроблокам
  (1080 → 1088): `width = crop-right - crop-left + 1`. `AND/video/VideoDecoder.kt`
- Опознание кодека — по «уникальным» байтам: `header == 0x40` = HEVC VPS (в H.264 такого нет); H.264 — если
  `avcType == 7 && hevcType !in 32..34` (нельзя детектить по HEVC 33/34: обычный H.264 P-slice с заголовком
  0x41 читается как HEVC type 32 и кодек «флапает»). `AND/video/VideoDecoder.kt`
- CSD: H.264 → `csd-0` (SPS) + `csd-1` (PPS); HEVC → **один** `csd-0` с VPS+SPS+PPS подряд, иначе
  `configure()` проходит, а картинки нет. `AND/video/VideoDecoder.kt`
- Параметр-сеты кэшируются (VPS/SPS/PPS) и инжектятся на keyframe; отправитель берёт их из format
  description, если набор полный, иначе из кэша. `Sender/VideoEncoder.swift`, `AND/sender/VideoEncoder.kt`

**MediaCodec: low-latency рецепт приёмника**
- `KEY_LOW_LATENCY = 1`, `KEY_PRIORITY = 0`, `"vendor.low-latency.enable" = 1`,
  `"vendor.qti-ext-dec-low-latency.enable" = 1`, `"vendor.qti-ext-dec-picture-order.enable" = 1`
  (выдача в decode order — иначе декодер резервирует ~4 кадра DPB, измерено ~130 мс dwell),
  `KEY_OPERATING_RATE = Short.MAX_VALUE` (без пейсинга к номинальному fps).
  `AND/video/VideoDecoder.kt`
- `KEY_MAX_INPUT_SIZE = maxOf(1_000_000, codedWidth * codedHeight / 2)` — при 1440p/4K фиксированный 1 МБ
  выбрасывал именно IDR, и картинка не стартовала. `AND/video/VideoDecoder.kt`
- Выбор варианта кодека: из `MediaCodecList(REGULAR_CODECS)` ищется имя, заканчивающееся на `.low_latency`,
  не `.secure`, поддерживающее MIME; иначе `createDecoderByType`. `AND/video/VideoDecoder.kt`
- Обязательный `stop()`/`release()` перед переконфигурацией и релиз инстанса даже если `configure()/start()`
  бросили исключение — иначе пул MediaCodec исчерпывается и дальше навсегда `NO_MEMORY`.
  `AND/video/VideoDecoder.kt`
- Смена Surface: `setOutputSurface()` + запрос keyframe; при исключении — полный stop+configure+keyframe.
  `AND/video/VideoDecoder.kt`

**Дроппинг кадров на приёмнике**
- Сеть → `LinkedBlockingQueue` (**unbounded**), декодерный поток забирает `poll(10 ms)`; закодированные кадры
  не дропаются — сохраняется reference chain (подход scrcpy). `AND/video/VideoDecoder.kt`
- `dequeueInputBuffer(8_000 µs)`; если input-буфера нет — кадр теряется и `framesDropped++`
  (то есть дропы происходят на входе кодека, а не в очереди). `AND/video/VideoDecoder.kt`
- Keyframe по запросу — не чаще `500` мс (`requestKeyframeIfNeeded`), запрос уходит как input-событие
  `COMMAND_REQUEST_KEYFRAME = 999`. `AND/video/VideoDecoder.kt`, `AND/input/InputEvent.kt`
- Диагностика dwell: время от `queueInputBuffer` до `dequeueOutputBuffer` по PTS, сводка раз в 5 с
  (`fed/rendered/dropped/queued/dwellAvg/dwellMax`) — «число, которое показывает, работает ли low-latency
  реально»; карта ограничена 256 записями. `AND/video/VideoDecoder.kt`

**Static-content frame pump (важнейший приём)**
- ScreenCaptureKit отдаёт кадры только при изменении картинки, а MediaCodec держит 2–4 кадра внутри и
  отпускает их лишь при поступлении нового входа — поэтому последнее изменение «залипает». Решение: слать
  повтор предыдущего кадра с частотой-полом `pumpFloorInterval = max(1/fps, 1/30)` (таймер 8 мс, но гейт по
  времени с момента **любого** энкода). `Sender/ScreenRecorder.swift`
- PTS повторов монотонно продолжают PTS реальных кадров: `lastPTS + 1/fps` (смешивание с отдельными
  host-часами заставляло VideoToolbox молча ронять повторы). `Sender/VideoEncoder.swift`
- Кадр для повтора копируется в собственный `CVPixelBuffer` (SCK забирает свой пул, когда захват затихает).
  `Sender/ScreenRecorder.swift`
- Ошибка, которую они уже прошли: жёсткий пол 0.015 с (66 fps) при настройке 60 fps давал 71–81 fps энкодов —
  перерасход битрейта и пикселизация. `Sender/ScreenRecorder.swift`

**Прочее видео**
- HEVC: «+30–50 % картинки на бит», контейнер не меняется (HVCC так же length-prefixed, как AVCC) — выбор
  кодека сделан параметром init, а не присваиванием после создания сессии (иначе сессия H.264, а
  parameter-set'ы читаются HEVC-API → пустые). `Sender/VideoEncoder.swift`
- Затемнение на приёмник делается **на пикселях** (`CIColorMatrix` через `CIContext`): gamma ramp
  виртуального дисплея применяется на этапе scanout и в захват не попадает. `Sender/VideoEncoder.swift`
- Android-отправитель: 1280×720, 8 Мбит/с, 30 fps, `KEY_I_FRAME_INTERVAL = 5` с, `COLOR_FormatSurface`,
  `KEY_LATENCY = 0`, `KEY_PRIORITY = 0` (в try/catch — поддерживаются не всеми), принудительный keyframe через
  `PARAMETER_KEY_REQUEST_SYNC_FRAME`. `AND/sender/VideoEncoder.kt`
- Аудио (Mac): AAC-LC, 48 кГц, стерео, 128 кбит/с, кадр 1024 сэмпла. `Sender/Constants.swift`
- Приёмник: mute отбрасывает аудио-пакеты, а не ставит трек на паузу — так поток остаётся на «живом крае».
  `AND/viewmodel/ReceiverViewModel.kt`

---

## 3. Обнаружение хоста (discovery)

**Сервисы mDNS**
- Приёмник анонсирует `_bettercast._tcp.` (имя = имя устройства) и `_bettercast._udp.` (имя
  `"<name> UDP"`) на одном и том же порту. `AND/network/ServiceAdvertiser.kt`
- Отправитель (Mac) анонсирует `_bettercast-sender._tcp.` — это то, что браузит Android-приёмник.
  `Sender/Constants.swift`, `AND/network/ServiceDiscovery.kt`
- ⚠️ Классическая ошибка: браузить `_bettercast._tcp.` с приёмника — значит найти самого себя и никогда не
  увидеть Mac. Типы «кто анонсирует» и «кто браузит» должны быть строго разными.
  `AND/network/ServiceDiscovery.kt`
- TXT-записи **не используются вообще**: `ServiceAdvertiser` задаёт только имя, тип и порт; `NsdServiceInfo`
  даёт имя/host/port. Идентификация (имя устройства) едет отдельным hello-JSON.
  `AND/network/ServiceAdvertiser.kt`, `AND/network/SenderInviter.kt`

**Подводные камни NsdManager (описаны прямо в коде)**
- `discoverServices` — это **запрос**, а не старт: реальный старт приходит в `onDiscoveryStarted`;
  `stopServiceDiscovery` завершается в `onDiscoveryStopped`. Повторный `discoverServices` до завершения
  предыдущего даёт `FAILURE_ALREADY_ACTIVE` (= 3) **навсегда, без ретрая** — список устройств пустеет до
  конца процесса. `AND/network/ServiceDiscovery.kt`
- Только один `resolveService` одновременно: второй падает с тем же кодом 3. `AND/network/ServiceDiscovery.kt`
- Решение: разделять «чего хотим» (`wantRunning`) и «состояние фреймворка» (`activeListener`,
  `startPending`, `stopPending`) + `pump()`, вызываемый из **каждого** колбэка; при ошибке — ретрай с
  `RETRY_DELAY_MS = 700` мс; очередь resolve сериализована, внутри — до 4 попыток с тем же backoff;
  дубликаты по serviceName заменяются; `onServiceLost` удаляет из списка. `AND/network/ServiceDiscovery.kt`
- Multicast lock обязателен на части OEM Wi-Fi стеков: `createMulticastLock("bettercast-nsd")`,
  `setReferenceCounted(false)`, acquire при старте browse, release при остановке; право
  `CHANGE_WIFI_MULTICAST_STATE`. `AND/network/ServiceDiscovery.kt`
- Браузинг включается только в idle-состоянии и глушится при `CONNECTED` (иначе зря держится multicast lock).
  `AND/viewmodel/ReceiverViewModel.kt`

**Fallback и ручной ввод**
- Ручное подключение host/port на стороне Mac-приёмника (`manualConnectHost`, `manualConnectPort`,
  `connectTo(host:port:)`) и отдельная кнопка ADB (`connectViaADB`). `Sender/ReceiverMode.swift`
- Invite-канал (Android → Mac): TCP-коннект к анонсированному порту, таймауты
  `CONNECT_TIMEOUT_MS = 5_000`, `OVERALL_TIMEOUT_MS = 8_000`; отправляется один JSON `DeviceHello`
  (`type = 99`, `keyCode = 770` = device hello, `deviceName`), затем разрыв; Mac сам перезванивает в
  listener приёмника. Успех invite ≠ установленный поток. `AND/network/SenderInviter.kt`
- Для ADB Mac делает `am start` перед каждым подключением — отсюда `launchMode="singleTask"` в манифесте.
  `AND/../../AndroidManifest.xml`

---

## 4. Сеть и особые случаи

**Hotspot (режим «нет роутера»)**
- Только телефон может быть хостом: у macOS нет публичного API Internet Sharing.
  `WifiManager.startLocalOnlyHotspot` не требует root/системных прав. `AND/network/HotspotManager.kt`
- SSID и пароль генерирует система, выбрать их нельзя и они меняются при каждом старте; запуск hotspots
  отключает телефон от Wi-Fi; интернета нет ни у одного устройства (это ожидаемо, не баг).
  `AND/network/HotspotManager.kt`
- Reservation живёт, пока держится объект: обязателен явный `close()`. `AND/network/HotspotManager.kt`
- Права: `CHANGE_WIFI_STATE` + на API 33+ `NEARBY_WIFI_DEVICES` (в манифесте `neverForLocation`), ниже —
  `ACCESS_FINE_LOCATION` (`maxSdkVersion="32"`) и **включённая геолокация** (это не то же самое, что
  выданное разрешение). `AND/network/HotspotManager.kt`, манифест
- Разбор ошибок: `ERROR_NO_CHANNEL` («выключите Wi-Fi и повторите»), `ERROR_GENERIC`,
  `ERROR_INCOMPATIBLE_MODE` («недоступно при включённом tethering»), `ERROR_TETHERING_DISALLOWED`
  (запрет оператора), `SecurityException`, `IllegalStateException`. `AND/network/HotspotManager.kt`
- Чтение кредов: API 30+ `softApConfiguration.ssid/passphrase`; ниже — deprecated `wifiConfiguration.SSID`,
  `preSharedKey`; SSID обрезается по `"`. `AND/network/HotspotManager.kt`
- После старта hotspot IP меняется → адрес перечитывается. `AND/viewmodel/ReceiverViewModel.kt`

**Wi-Fi QR (передача кредов телефон → Mac)**
- Строгий формат: `WIFI:S:<ssid>;T:WPA;P:<pass>;;`. `AND/ui/WifiQr.kt`
- Экранирование обязательно: `\`, `;`, `,`, `:`, `"` внутри значения префиксуются `\` — иначе парсер
  обрежет значение и Mac молча подключится с неверным паролем. `AND/ui/WifiQr.kt`
- QR 512×512, `Bitmap.Config.ARGB_8888`, рендер с `FilterQuality.None` (модули без размытия). `AND/ui/WifiQr.kt`

**Манифест / сборка**
- Права: `INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_MULTICAST_STATE`,
  `CHANGE_WIFI_STATE`, `NEARBY_WIFI_DEVICES`, `ACCESS_FINE_LOCATION (maxSdk 32)`, `FOREGROUND_SERVICE`,
  `FOREGROUND_SERVICE_MEDIA_PROJECTION`. Манифест
- `minSdk = 26`, `targetSdk = 34`, `compileSdk = 34`, JVM target 1.8, Compose BOM 2024.06.00,
  kotlinx-serialization-json 1.6.2, coroutines 1.7.3, zxing core 3.5.3, **нативных библиотек нет**
  (всё через MediaCodec). `gradle`
- Свои IP: перебор `NetworkInterface`, пропуск loopback/down, только IPv4. `AND/viewmodel/ReceiverViewModel.kt`

---

## 5. Ввод

**Модель события** (`AND/input/InputEvent.kt`)
- JSON-схема: `type:Int, x:Double, y:Double, keyCode:Int, deltaX:Double, deltaY:Double, eventId:Long`
  (`eventId` — монотонный `AtomicLong`).
- Типы: 0 mouseMove, 1 LMB down, 2 LMB up, 3 RMB down, 4 RMB up, 5 keyDown, 6 keyUp, 7 scroll, 99 command.
- Команды: `COMMAND_HEARTBEAT = 888`, `COMMAND_REQUEST_KEYFRAME = 999`; отдельно `770` — device hello
  (`AND/network/SenderInviter.kt`), `600..603` — trackpad-шорткаты Mission Control/Exposé/пространства
  (`Sender/InputHandler.swift`).
- `keyCode` у scroll перегружен «режимом жеста»: 1 = pinch-to-zoom, 2 = rotation, 3 = smart zoom,
  иначе — обычный двухпальцевый скролл (`Sender/InputHandler.swift`).
- `isCritical(type)` = LMB/RMB down/up, key down/up, command → дублирование ×3.

**Нормализация координат** (`AND/input/TouchHandler.kt`)
- Координаты нормализуются в 0..1 **относительно прямоугольника видео**, а не окна:
  `relX = x - videoLeft; nx = (relX / videoWidth).coerceIn(0,1)` (аналогично `ny`); тач в полях
  letterbox'а зажимается к краю, а не игнорируется. Если прямоугольник неизвестен — нормировка по всему view.
- `updateVideoRect(left, top, width, height)` вызывается из layout'а.
- Хост разворачивает обратно в экранные координаты своего дисплея:
  `x = bounds.origin.x + event.x * bounds.width` — привязка bounds к конкретному соединению
  (`displayBoundsMap: [UUID: CGRect]`), т.е. мультидисплейная маршрутизация per-connection.
  `Sender/InputHandler.swift`

**Два режима указателя**
- Touch-режим (по умолчанию): тап попадает туда, где палец; перетаскивание = mouseMove к пальцу.
- Cursor/trackpad-режим: относительное движение указателя
  `cursorX += dx / videoWidth * CURSOR_SENSITIVITY` (1.5, синхронизировано с iOS-версией), с clamp 0..1;
  все клики идут по позиции указателя, а не пальца — единственный способ попадать по мелким целям
  на 1920px-десктопе с телефона. `AND/input/TouchHandler.kt`

**Набор жестов**
- Одиночный тап = LMB down + задержка `TAP_DELAY_MS = 50` мс + up. `AND/input/TouchHandler.kt`
- Двойной тап = две пары down/up с интервалом 50 мс. Long press = начало drag (LMB down), затем move'ы,
  отпускание на ACTION_UP/CANCEL. `AND/input/TouchHandler.kt`
- Два пальца — drag = скролл, масштаб `SCROLL_SCALE_FACTOR = 0.5`, мёртвая зона 1 px; два пальца — тап
  (суммарное смещение < 30 px) = правый клик. `AND/input/TouchHandler.kt`
- Pinch = zoom: `deltaY = (scaleFactor - 1.0) * 100`, `keyCode = 1`. `AND/input/TouchHandler.kt`
- Три пальца = показать экранные контролы; жест перехватывается **до** детекторов и при этом снимает
  залипшую кнопку (иначе кнопка остаётся нажатой на хосте). `AND/input/TouchHandler.kt`

**Инъекция на хосте (Mac)**
- API: `CGEvent` (mouse/keyboard/tablet) + `event.post(tap: .cghidEventTap)`; требуется Accessibility —
  проверяется `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])`. `Sender/InputHandler.swift`
- Залипшие кнопки отслеживаются per-connection (`leftButtonDown/rightButtonDown: Set<UUID>`): движение с
  нажатой кнопкой обязано поститься как `.leftMouseDragged`/`.rightMouseDragged`, иначе не выделяется текст
  и не тянутся слайдеры; при отключении устройства кнопки принудительно отпускаются. `Sender/InputHandler.swift`
- `clickCount` передаётся через `mouseEventClickState`; скролл учитывает системную настройку
  `com.apple.swipescrolldirection` (отсутствие ключа = natural scrolling = true) и инвертирует дельты,
  потому что синтезированные события не проходят через системный flip. `Sender/InputHandler.swift`
- Жесты-desktop: pinch → `scrollWheel` с `.maskCommand`; rotation → horizontal scroll с `.maskControl`;
  trackpad-шорткаты → Ctrl+стрелка (virtualKey 0x7E/0x7D/0x7B/0x7C). `Sender/InputHandler.swift`
- Стилус: события планшета — `.tabletProximity` (vendorID 0x0BC0, productID 1, deviceID 1,
  capabilityMask 0x05C7) при входе/выходе из зоны, затем `leftMouseDown/Dragged` с
  `.mouseEventSubtype = tabletPoint`, `tabletEventPointPressure`, tilt как
  `tiltX = cos(azimuth) * cos(altitude)`, `tiltY = sin(azimuth) * cos(altitude)`. `Sender/InputHandler.swift`

---

## 6. Совместимость со старыми клиентами

`docs/ios12-legacy-receiver-plan.md`, `docs/macos-catalina-receiver-plan.md`
- Ключевой вывод: **пол** задаёт UI/lifecycle-оболочка, а не ядро. Сетевое ядро и декодер
  (Network.framework NWListener/NWConnection, VideoToolbox, AVSampleBufferDisplayLayer, AVAudioSession)
  работают на iOS 12 и macOS 10.15; блокируют: SwiftUI `App` (macOS 11+), `NavigationSplitView` (13+),
  незащищённые iOS-13 API (`overrideUserInterfaceStyle`, `UIImage(systemName:)` — «unrecognized selector»
  и краш).
- Числа: SDK `MinimumDeploymentTarget = 12.0`, `SwiftOSRuntimeMinimumDeploymentTarget = 12.2`
  (устройство 12.5.7 проходит); `SwiftConcurrencyMinimumDeploymentTarget = 15.0` — поэтому ядро написано
  без async/await, Combine и actors (GCD), запуск через классический `AppDelegate`+`UIWindow` без UIScene.
- Рекомендованная стратегия: **отдельный target** с низким deployment target, компилирующий только ядро
  + минимальный UIKit-экран (плоские кнопки/PNG вместо SF Symbols), исключая современный UI. Альтернатива —
  один target с `#available`-ветками (дешевле в поддержке, но правит рабочий код).
- Что деградируется: навигационная оболочка (таб-бар), onboarding/settings на SwiftUI, SF Symbols,
  тёмная тема через `overrideUserInterfaceStyle`, PiP; остаётся «голый» видеостек + сетевое ядро.
- Для старого Android-планшета практический пол — `minSdk 26` (Android 8); вендорские ключи MediaCodec
  нужно ставить в try/catch, HEVC может отсутствовать (рецепт фолбэка — H.264).
- Обратная совместимость протокола сделана «мягко»: отсутствие type-байта трактуется как видео
  (`AND/network/TcpClient.kt`), а версия кодека определяется по потоку, а не согласованием — старый
  отправитель продолжает работать без изменения handshake (`AND/video/VideoDecoder.kt`).
- Организационная деталь: `Constants.swift` — симлинк в пакет LegacyMacReceiver; в iOS-исходниках
  `BCConstants` использовать нельзя (xcodeproj его не включает) — там inline-литералы.

---

## 7. Прочие полезные приёмы

**Настройки** (`AND/data/SettingsStore.kt`)
- SharedPreferences `"bettercast.settings"`, обёрнутые в `StateFlow` (одни и те же значения правят и экран
  настроек, и внутрисессионное меню).
- Ключи/дефолты: `deviceName` (дефолт `"<Manufacturer> <Model>"` с заглавной первой буквой; пустое → дефолт),
  `aspectFill=false`, `audioEnabled=true`, `cursorMode=false`, `autoPipEnabled=true`, `themeMode=SYSTEM`,
  `donatePromptLaunchCount`, `donatePromptSilenced`.
- Запись — сразу `edit().apply()`; смена имени устройства действует только при следующем advertise (UI просит
  перезапуск) — то же ограничение, что на iOS.

**Wake locks / фон / lifecycle**
- Приёмник: `window.addFlags(FLAG_KEEP_SCREEN_ON)`. `AND/MainActivity.kt`
- Отправитель: foreground service `foregroundServiceType="mediaProjection"`, канал `"screen_capture"`,
  `IMPORTANCE_LOW`, `NOTIFICATION_ID = 1001`, `START_NOT_STICKY`; `MediaProjection.Callback.onStop` →
  освободить VirtualDisplay и `stopSelf()`. `AND/sender/ScreenCaptureService.kt`, манифест
- Android 14+ запрещает второй `createVirtualDisplay()` на одной проекции: при повороте делается
  `resize(w,h,dpi)` + `setSurface(...)` существующего VirtualDisplay. `AND/sender/ScreenCaptureService.kt`
- `launchMode="singleTask"` — иначе `am start` от Mac создаёт вторую Activity, второй ViewModel не биндит
  порт 51820 и пользователь видит «Failed to start server», пока первый экземпляр держит порт. Манифест
- `configChanges="orientation|screenSize|screenLayout|smallestScreenSize"` + `supportsPictureInPicture` —
  чтобы Activity (а с ней surface декодера) пережила PiP, а не пересоздавалась посреди потока. Манифест
- Immersive-режим включается **только** когда показывается поток: скрытые системные бары отдают нулевые
  инсеты и setup-экраны теряют отступы; при возврате фокуса режим переприменяется. `AND/MainActivity.kt`
- PiP: параметры (aspect ratio, sourceRectHint) публикуются в состоянии STARTED (на 12+ система читает их в
  resumed-кадре); ratio зажимается в `[0.419, 2.39]`; `0.419` вместо `0.4184`, потому что `Rational` в
  тысячных обрезает 0.4184 до 418/1000 — ниже системного порога 1/2.39. `AND/MainActivity.kt`

**Ошибки и наблюдаемость**
- Ошибки и статусы — отдельными `StateFlow<String>` (`statusMessage`, `errorMessage`, `inviteError`,
  `hotspotError`); строки резолвятся в VM через `getString(...)`, потому что `stringResource` доступен только
  в composable. `AND/viewmodel/ReceiverViewModel.kt`
- Состояния: `WAITING / CONNECTED / RECONNECTING / ERROR`; отдельные статусы для TCP-подключения,
  UDP-подключения, «переключение соединения», «приглашение отправлено». `AND/viewmodel/ReceiverViewModel.kt`
- Логи ограничиваются по частоте: первые 5 кадров и далее каждый 300-й; аудио — первые 3 и каждый 200-й;
  mouse-move на Mac — каждый 60-й. `AND/video/VideoDecoder.kt`, `Sender/InputHandler.swift`
- Диагностические карты ограничиваются (`> 256` → clear), чтобы застрявший энкодер/декодер не рос в памяти.
  `AND/video/VideoDecoder.kt`, `Sender/VideoEncoder.swift`
- Секреты подписи — из gitignored `keystore.properties` или переменных окружения, никогда из build-файла.
  `gradle`

---

## 8. Что НЕ стоит повторять

1. **Один номер порта для TCP и UDP.** `Constants.udpPort = 51821`, но Android-приёмник биндит UDP на порт
   TCP-сервера (51820). Единый источник истины и разные порты — иначе расхождение живёт годами.
2. **Дублирование framing-логики в четырёх местах** (`TcpClient`, `UdpClient`, `TcpSender`,
   `VideoEncoder.kt`/`VideoDecoder.kt`) — разбор NALU, length-prefix, PTS-заголовок переписаны независимо;
   выделять один модуль протокола.
3. **Почти дословное дублирование классов** `TcpClient`/`TcpSender` (accept/read/write/disconnect) и
   `sender/VideoEncoder` vs `video/VideoDecoder` (работа с CSD, NALU, AVCC).
4. **Перегрузка `keyCode` режимом жеста** (scroll 1/2/3, команды 770/888/999 в том же поле `type=99`) —
   вместо явных enum-полей; читаемость и расширяемость страдают.
5. **Дублирование критичных input-событий ×3 как единственная защита от потерь**, при наличии `eventId`,
   который на хосте, судя по коду инъекции, не используется для дедупликации.
6. **Агрессивный TCP-heartbeat раз в 500 мс** (~2 события/с) при уже включённом `SO_KEEPALIVE` —
   лишний трафик и лишние пробуждения.
7. **Неограниченная `LinkedBlockingQueue` перед декодером** + `put()`: при застрявшем декодере очередь
   растёт без предела (частично компенсируется sender-side гейтом `sendsInFlight >= 2`).
8. **Хрупкая эвристика определения кодека.** У них уже был баг: результат детекта кэшировался на весь
   процесс, и после H.264-сессии H.265-поток разбирался по правилам H.264 («fed=1093 rendered=0», чёрный
   экран). Определять кодек в handshake надёжнее, чем по байтам потока.
9. **Скан кадров на keyframe в горячем пути** (`isKeyframe` обходит все NALU каждого кадра для логов) —
   лишняя работа, дублирующая то, что и так знает декодер.
10. **Приватные CoreGraphics API** (`CGVirtualDisplay`) и доставание `displayID` через KVC в
    `VirtualDisplayManager.swift` — работает, но ломается без предупреждения; плюс серийник дисплея
    приходится эмулировать (FNV-1a хэш от имени устройства + таблица занятых серийников), чтобы macOS
    запоминал расположение монитора.
11. **Связность UI и сети**: `ReceiverViewModel` держит TCP-сервер, UDP-клиент, декодер, аудио, рекламу,
    discovery, hotspot и invite в одном классе (и дублирует создание UDP-клиента в двух методах) —
    для нового проекта лучше явные компоненты с внедрением зависимостей.
12. **Один файл на 298 КБ** (`BetterCastSenderApp.swift`) — крайняя точка, к которой такой стиль приводит.

---

## ТОП-7 идей, которые стоит взять

1. **Гейт перед энкодером, а не после.** `if (sendsInFlight >= 2) skip frame` — уже закодированные кадры
   не выбрасывать никогда, иначе рвётся reference chain; keyframe-запросы гейт игнорируют.
   `Sender/VideoEncoder.swift`
2. **Повтор предыдущего кадра с полом ~30 fps и монотонным PTS** — единственный способ вытолкнуть
   «залипший» кадр из внутреннего пайплайна MediaCodec (2–4 кадра) на статичной картинке.
   `Sender/ScreenRecorder.swift`, `Sender/VideoEncoder.swift`
3. **Low-latency рецепт MediaCodec**: `KEY_LOW_LATENCY=1`, `KEY_PRIORITY=0`, вендорские QTI-ключи
   low-latency + picture-order, `KEY_OPERATING_RATE=Short.MAX_VALUE`, `KEY_MAX_INPUT_SIZE = max(1 МБ, w*h/2)`,
   выбор варианта кодека с суффиксом `.low_latency`. `AND/video/VideoDecoder.kt`
4. **Размер картинки из SPS + crop-прямоугольник из outputFormat** вместо констант 1920×1080 (иначе 1440p/4K
   не заводится вовсе, а выровненные по макроблокам размеры дают неверный aspect ratio).
   `AND/video/SpsParser.kt`, `AND/video/VideoDecoder.kt`
5. **Единый механизм ресинхронизации**: throttled keyframe-запросы
   (`max(0.3, keyframeInterval/3)`, антидребезг 500 мс) + детект пропуска по `frameId` + дублирование
   критичных input-событий. `Sender/VideoEncoder.swift`, `AND/network/UdpClient.kt`, `AND/input/InputEvent.kt`
6. **Адаптивный битрейт с памятью о точке излома** (`adaptCeiling`, cut ×0.7, восстановление ниже потолка,
   «стоп резать, если дропы не падают», окна тишины для возврата полосы) + `DataRateLimits` = 1.5× среднего
   битрейта на окно. `Sender/VideoEncoder.swift`
7. **Надёжный discovery и путь без роутера**: state-machine вокруг `NsdManager`
   (`wantRunning` vs `activeListener`, `pump()` из колбэков, backoff 700 мс, сериализованный resolve,
   multicast lock) + LocalOnlyHotspot с корректным Wi-Fi-QR (`WIFI:S:…;T:WPA;P:…;;` с экранированием
   `\ ; , : "`). `AND/network/ServiceDiscovery.kt`, `AND/network/HotspotManager.kt`, `AND/ui/WifiQr.kt`
