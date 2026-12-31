# Криптография в ZABOR: состав и свойства / ZABOR Cryptography Notice

> Редакция от 30 декабря 2026 года. Предыдущая редакция — от 28 декабря 2026 года.
> Русская версия является основной и имеет преимущественную силу при расхождении с переводом.
> The Russian version is authoritative; the English translation follows below.

Документ описывает применяемые криптографические средства, их назначение и **границы защитных свойств**. Он предназначен для пользователей, исследователей безопасности и при подготовке ответов на запросы уполномоченных органов.

---

## Русская версия

### 1. Назначение

Криптография в ZABOR применяется для защиты **обмена сообщениями, файлами и служебными пакетами** между участниками, а также для защиты **данных сессии и закрытого ключа переписки**, хранящихся локально на устройстве пользователя. Прочие локально хранимые данные — история сообщений и полученные файлы — в состоянии покоя не шифруются (см. раздел 5). Защита голосового и видеотракта обеспечивается штатными средствами WebRTC (DTLS-SRTP для медиапотока RTP; в режиме ультранизкой задержки ULL голос передаётся по неупорядоченному каналу данных WebRTC `zabor-ultra-voice-v2` — SCTP поверх DTLS с автоматическим откатом на 10 мс RTP). Дополнительно при выключенном `relay_only` и активном ULL клиент согласует поверх DTLS-канала `zabor-ultra-voice-v2` прямой зашифрованный UDP-транспорт `udp-adpcm-2ms` (эфемерный ECDH P-256, `HKDF-SHA256` с salt `zabor-ull-udp-v1`, `AES-256-GCM` с детерминированным 96-битным направленным nonce по 64-битному счётчику, 18-байтным AAD-заголовком с маскированием первых 10 байт ключом `HMAC-SHA256` от счётчика и 64-битным скользящим окном защиты от повтора) с мгновенным автоматическим откатом на `dc-adpcm-2ms` / `rtp-10ms`. Поскольку параметры прямого UDP-туннеля передаются внутри WebRTC DataChannel, клиент дополнительно подписывает пакет согласования `UDP_SETUP` (`opcode = 4`, домен `zabor-ull-udp-setup-v1`) долговременным ключом личности `ChatIdentity` (ECDSA P-256 по идентификаторам отправителя и получателя, `nonce`, эфемерному ключу ECDH и списку кандидатов). Для собеседников с уже закреплённым ключом в `trusted_keys` неподписанный downgrade и поддельные подписи отклоняются, блокируя активного посредника (MITM) на согласовании прямого UDP-туннеля; для ещё не закреплённых собеседников (первый голосовой контакт без предварительного обмена ключами, при котором клиент пытается предварительно запросить ключ `GetChatPublicKey` с лимитом `1500 мс`) и для самого DTLS-канала WebRTC (чей отпечаток по-прежнему не сверяется вне канала сигнализации) ограничение риска активного посредника сохраняется (см. раздел 4.7). Маскирование первых 10 байт заголовка скрывает статическую сигнатуру и открытый `session_id`, но размеры и частота пакетов (до `500` пакетов/с при активной речи) не маскируются, поэтому статистический анализ трафика остаётся возможным. При включённом режиме `relay_only` прямой UDP-транспорт полностью не создаётся, и весь трафик `zabor-ultra-voice-v2`, как и RTP, проходит исключительно через TURN. Живая двухкомпьютерная приёмка нативного голосового тракта остаётся незавершённой.

### 2. Применяемые алгоритмы

Официальный клиент ZABOR 4.0.1 (`com.zabor.desktop`, гибридный стек Tauri + Rust, установка в `C:\Program Files\ZABOR\ZABOR.exe`) не требует private-допуска клиента; аутентификация аккаунта выполняется существующим серверным API. Сессия и закрытый ключ личности сохраняются под current-user DPAPI (`ZNS1`, `zabor-native-v1`) в `%APPDATA%\zabor-desktop-hybrid\native-profile`. Одноразовая автоматическая миграция из прежней Electron-версии (`%APPDATA%\zabor-desktop`) удалена начиная с 4.0.1; при снятии флажка сохранения локальных данных в установщике очищаются только каталоги гибридного профиля (`%APPDATA%\zabor-desktop-hybrid\native-profile` и `%LOCALAPPDATA%\zabor-desktop-hybrid\webview`). Это не добавляет E2EE, прямую секретность или шифрование истории/кэша. Алгоритмы переписки и WebRTC не изменены; полная live/двухкомпьютерная криптографическая приёмка не завершена.

Гибридный account/persistent fixture от 17 ноября использует исходные Rust
AuthClient/Application/ChatEngine, current-user DPAPI для сессии/JWK и owner-separated
SQLite для TOFU. Saved credentials и закрытые ключи не возвращаются в WebView через
resume/события, однако введённый в форме пароль передаётся из React в Rust. В постоянном
профиле закрытие окна, в том числе при ожидающем ответа сохранении настроек звука,
сохраняет зашифрованный файл сессии для следующего запуска. Native
owner/generation/ticket/grant проверки являются ограничением доступа и жизненного
цикла IPC, не новым шифрованием или аутентификацией собеседника. Tracked файловые
append/flush и отображение native progress не меняют P-256/AES-GCM/DTLS, wire-format,
KDF, прямую секретность или шифрование истории/кэша на диске. Проверки проводятся на
синтетических аккаунтах/loopback; полная приёмка и private установщик не завершены.

Hybrid и совместимый Electron используют подтверждения приёма на том же файловом
канале SCTP/DTLS: отправитель удерживает в полёте не более 16 кадров и ждёт
подтверждения записи каждого блока в точном порядке, а готовый файл проверяется по
размеру и SHA-256. Эти подтверждения управляют потоком и не вводят новых ключей,
аутентификации собеседника или шифрования данных на диске.

Явный `receiver-probe` UI-вариант использует тот же исходный native test transport и owned fixture, что и `media-bench`, затем локальный бинарный RGBA IPC. Прикладные криптографические форматы, рабочие ключи и проверки доверия не меняются. Проверка fixture handle/title не является аутентификацией собеседника. Агрегатные capture timings и локальные canvas-тесты не доказывают E2EE, безопасность удалённых звонков или выпущенного клиента.

Явный `device-probe` от 14 ноября использует только локальный native захват камеры или WASAPI микрофона без RTC peers/сервера, не отправляет медиа, не создаёт записи, не открывает профили/ключи и не меняет криптографические алгоритмы или защитные свойства. Приёмка физических устройств не является проверкой шифрования звонков.

Явный `media-bench` headless benchmark от 13 ноября 2026 года использует штатный транспорт native libwebrtc между независимыми test peers на одной машине. SDP/ICE согласуются только в памяти, внешние ICE/account/SFU службы не задаются, синтетическое fixture-окно не является рабочей сессией пользователя. Профили, JWK, DPAPI, TOFU и прикладные форматы шифрования не читаются и не меняются. Проверка title/handle тестового окна — ограничение захвата стенда, не аутентификация собеседника или дополнительная криптозащита. Этот тест не доказывает удалённую сетевую совместимость, E2EE, прямую секретность или готовность клиента.

Дополнение от 9 ноября 2026 года: явный native copy-import не считает Electron safeStorage ciphertext форматом DPAPI. Независимо одобренный helper расшифровывает только snapshot в памяти; native повторно защищает сессию/JWK current-user DPAPI (`ZNS1`, `zabor-native-v1`). Аккаунт проверяется отдельным серверным входом, глобальный exported JWK — по независимо подтверждённому открытому P-256 ключу, не по своему `userId` или self-hash. Explicit recovery повторяет owner/login/key admission; receipts не заменяют аутентификацию и не защищают от malicious same-user process. Алгоритмы связи, TOFU и ограничения прямой секретности не изменены. Это отдельный development CLI, не автоматический импорт или принятие совместимости реального Chromium; см. [native-import-command.md](docs/migration/native-import-command.md).

Разрабатываемый нативный клиент использует rustls для HTTPS/WebSocket TLS и libwebrtc для DTLS/SRTP/SCTP. Резервный текстовый чат v1 использует RustCrypto ECDH P-256 и AES-GCM-256 с 12-байтовым случайным IV и прежним JSON-пакетом `iv`/`data`; ключ выводится непосредственно из общего секрета, без нового KDF. Формат проверяется против Web Crypto API. Сессия и JWK переписки находятся под Windows DPAPI текущего пользователя в отдельном native beta-профиле, с версионированной оболочкой `ZNS1` и дополнительным контекстом `zabor-native-v1`. Доверенные открытые ключи закрепляются отдельно для каждой пары владелец/собеседник в SQLite и переживают выход. Это сохраняет ограничения TOFU и отсутствие прямой секретности. Автоматический импорт старого `safeStorage` не включён. Подпись сборки использует прежний HMAC-SHA256 формат; секрет поступает только из окружения. Пакеты синхронизации истории и удаления (`sync-messages`, `sync-deletions`) передаются в том же зашифрованном конверте или по DTLS-каналу и не вводят новых алгоритмов, ключей или KDF.

Клиентский модуль Rust WASM для voicing не выполняет криптографические операции и не меняет перечисленные алгоритмы, ключи, safeStorage или модель доверия. Сравнительный режим `--legacy-dsp` также не меняет шифрование и маршруты передачи.

При переключении P2P/SFU возможно временное параллельное существование транспортных соединений до подтверждения первого видеокадра зрителем. Голос микрофона не переключается на SFU; для удалённого управления используется прямой канал данных WebRTC с упорядоченной надёжной доставкой. Это не добавляет прикладное E2EE и не изменяет перечисленные ниже ограничения модели доверия.

| Назначение | Алгоритм | Реализация | Где применяется |
| --- | --- | --- | --- |
| Защита медиапотока и прямого соединения | DTLS-SRTP | WebRTC | Прямой маршрут (P2P) и соединение с медиа-узлом SFU (при >= 3 зрителях стрима) |
| Согласование ключа обмена сообщениями | ECDH, кривая P-256 | Web Crypto API | Только резервный маршрут |
| Шифрование сообщений и служебных пакетов | AES-GCM, ключ 256 бит, 96-битный вектор инициализации | Web Crypto API | Только резервный маршрут |
| Генерация вектора инициализации | `crypto.getRandomValues` | Web Crypto API | Резервный маршрут |
| Проверка целостности передаваемых файлов | SHA-256 | `node:crypto` | Оба маршрута |
| Защита данных сессии и ключа переписки | Шифрование средствами операционной системы: DPAPI (Windows), Keychain (macOS) | Electron `safeStorage` | Локально на устройстве |

### 2.1. Офлайн-чат v2 и X3DH-lite (редакция 24 декабря 2026 года)

Для офлайн-доставки реализован отдельный формат `version = 2`: постоянный ключ личности P-256 (`ChatIdentity`) не ротируется каждый месяц; подписанный `SignedPreKey` меняется при смене UTC-эпохи `YYYY-MM` и подписывается постоянным ключом; одноразовые `PreKeys` хранятся как публичные ключи на сервере и как закрытые ключи в DPAPI-файле `chat-prekeys.enc` на устройстве. Закрытая часть использованного OPK удаляется из локального хранилища сразу после расшифрования. При отправке конверта клиент проверяет подпись `SignedPreKey` по закреплённому ключу личности, считает X3DH-lite (3 общих секрета ECDH `IKs×SPKr`, `EKs×IKr`, `EKs×SPKr`, плюс четвёртый при наличии `OPKr`), выводит ключ `HKDF-SHA256` с солью `zabor-chat-v2-x3dh` и info из канонического порядка идентификаторов и шифрует `AES-256-GCM` с 12-байтовым случайным nonce и AAD по версии, отправителю, получателю, эпохе, `envelopeId`, одноразовому ключу отправителя и идентификаторам prekey. Сервер хранит только шифротекст `nonce(12) || ciphertext || tag(16)` и публичные параметры; байты файлов в конверт не входят. Для чтения открытого ключа личности без расхода одноразового prekey используется `GetChatIdentityKey`; `GetChatPublicKey` по-прежнему выдаёт и атомарно списывает OPK при отправке офлайн-конверта. Зашифрованные квитанции прочтения `read-through` допускаются к передаче через офлайн-конверты тем же каналом `AES-256-GCM`. После исчерпания OPK предусмотрен fallback на `SignedPreKey`, поэтому прямая секретность таких конвертов ограничена выбранным prekey. Активный сервер до первой ручной сверки может подменить ключ личности при первом контакте (TOFU); после закрепления смена ключа не перезаписывается молча, а требует явной пере-привязки. В интерфейсе доступны три составные белые фигуры (39 бит из `SHA-256` канонического JWK), 12-значный код и полный hex; они относятся к ключу личности и не являются DTLS-отпечатком. Функции подписи и проверки DTLS-отпечатка реализованы и покрыты модульными тестами, но транспортное подключение подписи к WebRTC-сигнализации в этой редакции ещё не включено; поэтому защита прямого маршрута от активного посредника остаётся ограниченной. Владелец устройства по-прежнему может вручную скопировать уже полученные сообщения.

### 3. Как защищается содержимое: два маршрута

Нативный файловый маршрут использует `zabor-chat-files-v1` (SCTP поверх DTLS). JSON-заголовок каждого блока содержит version/senderId/targetId/messageId/transferId/type/offset и предваряется четырёхбайтовой big-endian длиной. Файловые байты не передаются через SignalR. Имя, размер и SHA-256 передаются в metadata обычного защищённого управляющего канала; локальные пути, имена кэша и savedPath исключены из wire-format. SHA-256 проверяет соответствие полученных байтов объявленному хешу, не заменяя аутентификацию собеседника и не добавляя прямую секретность. Автоматическое кэширование входящих изображений (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp` до 10 МиБ) сразу при получении и отправка изображений из буфера обмена (Ctrl+V, до 16 МиБ) используют тот же канал DTLS/SCTP и проверку SHA-256. Очистка входящего изображения удаляет только локальную копию из кэша и отключает повторную автозагрузку до явного запроса пользователя. Кэш и самостоятельно сохранённые копии не получают дополнительного шифрования на диске.

Защита содержимого устроена по-разному в зависимости от маршрута, и это различие принципиально.

**Прямой маршрут (P2P).** Соединение устанавливается напрямую между участниками по WebRTC. Содержимое защищено **транспортным шифрованием WebRTC (DTLS)**. Прикладной слой шифрования на этом маршруте **не применяется**: приложение передаёт данные по каналу данных WebRTC, полагаясь на защиту самого транспорта. Пассивный сервер, лишь передающий сигнальные сообщения, содержимого прямого соединения не видит. При этом отпечатки DTLS согласуются через сервер сигнализации и в интерфейсе между участниками вне канала связи не сверяются, поэтому сервер, действующий активно, способен подменить параметры соединения и выступить посредником (MITM); защита от активной подмены на прямом маршруте ограничена (см. п. 4.7).

**Резервный маршрут через сервер (v1).** Когда прямое соединение не установлено, пакеты передаются через сервер приложения. На этом маршруте применяется прикладное шифрование v1; офлайн-конверты v2 описаны в разделе 2.1:

1. На устройстве каждого пользователя формируется долговременная пара ключей ECDH P-256. Открытый ключ передаётся собеседнику; закрытый ключ не покидает устройство.
2. Из общего секрета ECDH выводится симметричный ключ AES-GCM-256, которым шифруются сообщения и служебные пакеты.
3. Доверие к открытому ключу собеседника устанавливается по модели **trust on first use**: отпечаток ключа сохраняется при первом контакте, дальнейшее изменение отпечатка считается признаком подмены и пакет не принимается.

**Следствие, которое Оператор указывает прямо:** согласование ключей ECDH и проверка отпечатка относятся **только к резервному маршруту**. На прямом маршруте прикладного согласования ключей не происходит, поэтому данная проверка его не защищает; там действует защита транспорта WebRTC. Документ [docs/chat-data-flow.md](docs/chat-data-flow.md) фиксирует это соответствие, а [docs/compliance-checklist.md](docs/compliance-checklist.md) — как открытый вопрос.

### 4. Границы защитных свойств

Beta использует отдельный локальный профиль `zabor-desktop-beta` с тем же механизмом Electron `safeStorage`. Ключи и доверенные отпечатки stable автоматически не переносятся. Совместимость прямого Rust/DPAPI-импорта с форматом `safeStorage` не подтверждена, такой импорт не включён; испытания проводятся отдельными аккаунтами. Алгоритмы и маршруты шифрования остаются прежними.

Оператор прямо указывает ограничения, чтобы заявления о защите не толковались шире, чем они есть:

1. **Для живого маршрута v1 прямая секретность отсутствует.** Долговременный ключ не меняется от сессии к сессии; компрометация закрытого ключа, в том числе при полном доступе к устройству, позволяет расшифровать ранее перехваченные сообщения. Для офлайн-конвертов v2 используется X3DH-lite с удалением использованного OPK; при исчерпании OPK fallback на `SignedPreKey` сохраняет этот риск.
2. **В v1 ключ выводится непосредственно из общего секрета ECDH**; в v2 ключ выводится через `HKDF-SHA256` с salt `zabor-chat-v2-x3dh`, info из канонических идентификаторов и AAD по метаданным конверта.
3. **Используется модель trust on first use.** Для v2 доступны сверка трёх фигур, 12-значного кода и SHA-256, а смена закреплённого ключа требует явной пере-привязки; до первой ручной сверки активный сервер может подменить ключ при первом контакте.
4. **Защита локальных данных зависит от операционной системы.** Ключ переписки и данные сессии шифруются средствами ОС; при отсутствии такой возможности в системе защита не применяется.
5. **Метаданные не защищаются.** Оператору доступны сведения о том, кто с кем, когда и в каком объёме обменивается сообщениями (см. раздел 3.3 [PRIVACY.md](PRIVACY.md)).
6. **Резервный маршрут использует сервер.** При невозможности прямого соединения шифрованные пакеты передаются через сервер, который видит метаданные, но не содержимое.
7. **На прямом маршруте отпечаток DTLS не сверяется вне канала сигнализации, а в режиме SFU узел пересылает RTP-пакеты стрима.** Согласование транспортных ключей WebRTC проходит через сервер сигнализации, а средства сверки отпечатка между участниками в интерфейсе не предусмотрены; поэтому активный сервер сигнализации способен выступить посредником (MITM) на прямом маршруте, включая голосовой и видеотракт. Сверка трёх фигур и 12-значного кода относится к ключу личности и не заменяет проверку DTLS-отпечатка; подпись последнего пока не подключена к сигнализации. Кроме того, при просмотре трансляции экрана 3 и более активными зрителями (`>= 3`) поток трансляции экрана передаётся через медиа-узел SFU Оператора, который является стороной транспортного соединения DTLS-SRTP и перешифровывает пакеты RTP в оперативной памяти для каждого зрителя (без записи и хранения на сервере).
8. **Офлайн-конверты несут только шифрованные метаданные и текст.** Файловые байты передаются лишь по P2P/DTLS при одновременном онлайне; если отправитель вышел из сети, получатель получает состояние «файл недоступен — отправитель вышел», а не вечное ожидание. Метаданные (отправитель, получатель, эпоха, вид, размер, время) сервер видит и после удаления конверта по ACK/смене эпохи они могут оставаться в технических журналах в пределах раздела 9 [PRIVACY.md](PRIVACY.md).

### 5. Ключи и их местонахождение

Обычный выход из учётной записи не очищает локальные отпечатки доверенных ключей собеседников. Они сохраняются для проверки при повторном входе и удаляются при явной очистке данных приложения.

Закрытые ключи формируются и хранятся **исключительно на устройствах пользователей**. Оператор не формирует, не получает, не хранит и не имеет технической возможности получить ключи шифрования переписки. Средства расшифрования содержимого сообщений в серверной части не реализованы.

Постоянный ключ личности и закрытые части signed/one-time prekey хранятся на устройстве под DPAPI в `owners/<owner_id>/chat-identity.enc` и `chat-prekeys.enc`; публичные ключи, подписи и отпечатки — в серверных таблицах `UserChatKeys` и `UserChatPreKeys` и в локальном `trusted-keys.sqlite3`. Одноразовый публичный prekey выдаётся получателю не более одного раза; после успешной расшифровки его закрытая часть удаляется. Смена UTC-эпохи в 00:00:00Z 1-го числа удаляет старые `chat-YYYY-MM.sqlite3`, `chat-files/YYYY-MM/` и серверные конверты не текущей эпохи; `trusted-keys.sqlite3` сохраняется. Администратор ПК с доступом к профилю, вредоносный процесс или скриншот могут увидеть уже отображаемые сообщения, хотя закрытые ключи и каналы остаются защищены.

### 6. Защита от подделки сборок

Восстановление личного звонка проверяет идентификатор прежней сессии и текущую аутентифицированную учётную запись. Идентификатор не заменяет пароль и не является дополнительным шифрованием медиапотока; после явного завершения звонка он больше не позволяет возобновление.

Приложение проверяет подлинность сборки, передавая серверу подпись сборки. Механизм описан в [docs/client-attestation.md](docs/client-attestation.md). Он предназначен для ограничения доступа к серверам Оператора и **не является** средством защиты содержимого переписки.

### 7. Публично доступный исходный код и экспортный контроль

1. Исходный код приложения распространяется открыто по лицензии [GPL-3.0](LICENSE).
2. Средства криптографической защиты, описанные в настоящем документе, **не разработаны Оператором**: используется интерфейс Web Crypto API, входящий в состав среды исполнения, и штатные средства WebRTC.
3. Оператор не поставляет отдельного криптографического программного обеспечения, не предоставляет услуг шифрования связи и не осуществляет деятельность по техническому обслуживанию шифровальных средств.
4. **Оператор является физическим лицом и не является лицензиатом ФСБ России** по видам деятельности, связанным с шифровальными (криптографическими) средствами. Использование криптографической защиты в открыто распространяемом приложении оценивается отдельно; см. [docs/compliance-checklist.md](docs/compliance-checklist.md).

### 8. Сообщения об уязвимостях

Порядок сообщения о недостатках криптографической защиты — в [SECURITY.md](SECURITY.md).

---

## English version

### 1. Purpose

Cryptography in ZABOR protects the **exchange of messages, files and control packets** between participants, and protects the **session data and the private messaging key** stored locally on the user's device. Other locally stored data — message history and received files — is not encrypted at rest (see section 5). Protection of the voice and video path is provided by native WebRTC facilities (DTLS-SRTP for the RTP media stream; in ultra-low latency ULL mode voice is carried over the unordered WebRTC data channel `zabor-ultra-voice-v2` — SCTP over DTLS with automatic fallback to 10 ms RTP). Additionally, when `relay_only` is off and ULL is enabled, clients negotiate over the DTLS `zabor-ultra-voice-v2` channel an optional direct encrypted UDP transport `udp-adpcm-2ms` (ephemeral P-256 ECDH, `HKDF-SHA256` with salt `zabor-ull-udp-v1`, `AES-256-GCM` with deterministic 96-bit directional counter nonces, an 18-byte header AAD whose first 10 bytes are masked via per-direction `HMAC-SHA256` over the counter, and a 64-bit sliding anti-replay window) with immediate automatic fallback to `dc-adpcm-2ms` / `rtp-10ms`. Because direct-UDP setup travels over the WebRTC DataChannel, the client additionally signs the `UDP_SETUP` message (`opcode = 4`, domain `zabor-ull-udp-setup-v1`) with its long-term `ChatIdentity` key (P-256 ECDSA over sender and recipient identifiers, `nonce`, ephemeral ECDH key and candidate list). For peers whose key is already pinned in `trusted_keys`, unsigned downgrades and invalid signatures are rejected, blocking an active intermediary (MITM) on direct-UDP negotiation; for unpinned peers (first voice contact before key pinning, during which the client prefetches `GetChatPublicKey` with a `1500 ms` cap) and for the WebRTC DTLS channel itself (whose fingerprint is still not verified out of band), the active signaling-server MITM limitation remains (see section 4.7). Masking the first 10 header bytes hides the static magic and plaintext `session_id`, but packet sizes and cadence (up to `500` pps during active speech) are not disguised, so statistical traffic analysis remains possible. When `relay_only` is enabled, the direct UDP transport is not created at all and all `zabor-ultra-voice-v2` traffic, like RTP, transits TURN relays exclusively. Live two-computer acceptance of the native voice pipeline remains pending.

### 2. Algorithms used

The hybrid account/persistent fixture of 17 November reuses the original Rust
AuthClient/Application/ChatEngine, current-user DPAPI for sessions/JWKs and owner-separated
SQLite for TOFU. Resume/events return no saved credentials or private keys to WebView,
although form-entered passwords pass from React to Rust. Closing a window with a persistent
profile, including while an audio-settings save is awaiting a reply, preserves the
encrypted session file for the next launch. Native owner/generation/ticket/
grant checks constrain IPC access/lifetime; they add neither encryption nor peer
authentication. Tracked file append/flush and native progress presentation change no
P-256/AES-GCM/DTLS algorithm, wire format, KDF, forward-secrecy property or history/cache
at-rest protection. Synthetic-account/loopback testing is not complete acceptance or a
finished private installer.

Hybrid and compatible Electron clients use receive receipts on the same SCTP/DTLS file
channel: the sender keeps at most 16 frames in flight and waits for confirmation that
each chunk was written in exact order, and the completed file is checked against its size
and SHA-256. These receipts provide flow control and add no keys, peer authentication, or
encryption at rest.

The official ZABOR 4.0.1 client (`com.zabor.desktop`, hybrid Tauri + Rust stack, installed per-machine to `C:\Program Files\ZABOR\ZABOR.exe`) requires no private client admission; account authentication uses the existing server API. Sessions and the private identity key are stored under current-user DPAPI (`ZNS1`, `zabor-native-v1`) in `%APPDATA%\zabor-desktop-hybrid\native-profile`. One-shot automatic migration from the legacy Electron profile (`%APPDATA%\zabor-desktop`) has been removed starting in 4.0.1; explicitly unchecking "keep local data" in the installer clears only the hybrid profile directories (`%APPDATA%\zabor-desktop-hybrid\native-profile` and `%LOCALAPPDATA%\zabor-desktop-hybrid\webview`). This adds neither E2EE, forward secrecy nor history/cache encryption. Messaging/WebRTC algorithms are unchanged; full live/two-computer cryptographic acceptance remains pending.

The explicit receiver-probe UI variant uses the same original native test transport
and owned fixture as media-bench, then local binary RGBA IPC. No application cryptographic
format, working keys or trust checks are changed. Fixture handle/title validation is
not peer authentication. Aggregate capture timing and local canvas tests establish no
E2EE, remote-call or released-client security property.

Explicit device-probe of 14 November uses local native camera/WASAPI microphone
capture only, without RTC peers/server or media submission. It makes no recordings,
opens no profiles/keys and changes no cryptographic algorithm or security property.
Physical-device testing is not call-encryption acceptance.

Explicit media-bench headless testing of 13 November 2026 uses native libwebrtc's
existing transport between independent test peers on one machine. SDP/ICE negotiate
in memory only; external ICE/account/SFU services are not configured, and the synthetic
fixture window is not a user's working session. Profiles, JWKs, DPAPI, TOFU and
application encryption formats are neither read nor changed. Fixture title/handle
validation limits test capture; it is not peer authentication or additional encryption.
This test establishes neither remote-network compatibility, E2EE, forward secrecy nor
client readiness.

Addendum of 9 November 2026: explicit native copy-import does not treat Electron safeStorage ciphertext as DPAPI. An independently approved helper decrypts only a snapshot in memory; native re-protects sessions/JWKs using current-user DPAPI (`ZNS1`, `zabor-native-v1`). Account proof comes from separate server login, and the global exported JWK is checked against an independently confirmed P-256 public key, not its asserted `userId` or self-hash. Explicit recovery repeats owner/login/key admission; receipts do not replace authentication or protect against a malicious same-user process. Communication algorithms, TOFU and forward-secrecy limitations remain unchanged. This is a separate development CLI, not automatic import or accepted real-Chromium compatibility; see [native-import-command.md](docs/migration/native-import-command.md).

The native client under development uses rustls for HTTPS/WebSocket TLS and libwebrtc for DTLS/SRTP/SCTP. Fallback text chat v1 uses RustCrypto ECDH P-256 and AES-GCM-256 with a random 12-byte IV and the existing `iv`/`data` JSON envelope; the key is the direct shared secret, without a new KDF. The format is tested against Web Crypto. Sessions and messaging JWKs use current-user Windows DPAPI in a separate native beta profile, with a versioned `ZNS1` wrapper and `zabor-native-v1` additional context. Public-key pins are stored per owner/peer pair in SQLite and survive sign-out. TOFU limitations and the lack of forward secrecy remain. Automatic legacy `safeStorage` import is not enabled. Build attestation retains the existing HMAC-SHA256 format and obtains its secret only from the environment. History-sync and deletion packets (`sync-messages`, `sync-deletions`) use the same encrypted envelope or DTLS channel and add no new algorithms, keys or KDF.

The client Rust WASM voicing module performs no cryptographic operations and does not change the listed algorithms, keys, safeStorage or trust model. The `--legacy-dsp` comparison mode does not change encryption or transmission routes either.

During P2P/SFU transitions, transport connections may temporarily coexist until the viewer confirms reception of a first video frame. Microphone audio does not switch to SFU; remote control uses a direct WebRTC data channel with ordered, reliable delivery. This does not add application-layer E2EE or change the trust-model limitations listed below.

| Purpose | Algorithm | Implementation | Where applied |
| --- | --- | --- | --- |
| Media stream and direct connection protection | DTLS-SRTP | WebRTC | Direct route (P2P) and SFU media node route (at >= 3 stream viewers) |
| Messaging key agreement | ECDH, curve P-256 | Web Crypto API | Fallback route only |
| Message and control packet encryption | AES-GCM, 256-bit key, 96-bit IV | Web Crypto API | Fallback route only |
| IV generation | `crypto.getRandomValues` | Web Crypto API | Fallback route |
| Integrity of transferred files | SHA-256 | `node:crypto` | Both routes |
| Session data and messaging key protection | Operating system encryption: DPAPI (Windows), Keychain (macOS) | Electron `safeStorage` | Locally on device |

### 2.1. Offline chat v2 and X3DH-lite (revision of 24 December 2026)

Offline delivery has a separate `version = 2` format: the long-term P-256 identity key (`ChatIdentity`) is not rotated monthly; the signed `SignedPreKey` changes on a UTC `YYYY-MM` epoch and is signed by the identity key; one-time `PreKeys` are stored as public keys on the server and as private keys in the DPAPI-protected `chat-prekeys.enc` on the device. The private part of a consumed OPK is removed locally immediately after decryption. When sending an envelope the client verifies the `SignedPreKey` signature against the pinned identity key, computes X3DH-lite (three ECDH secrets `IKs×SPKr`, `EKs×IKr`, `EKs×SPKr`, plus a fourth when `OPKr` exists), derives a key with `HKDF-SHA256`, salt `zabor-chat-v2-x3dh`, info from the canonical identity order, and encrypts with `AES-256-GCM`, a random 12-byte nonce and AAD over version, sender, recipient, epoch, `envelopeId`, the sender ephemeral key and the prekey identifiers. The server holds only ciphertext `nonce(12) || ciphertext || tag(16)` and public parameters; file bytes never enter an envelope. Read-only identity lookups use `GetChatIdentityKey` without consuming a one-time prekey, while `GetChatPublicKey` remains for atomic OPK issuance during offline envelope sends. Encrypted `read-through` read receipts may travel inside offline envelopes using the same `AES-256-GCM` channel. After OPKs are exhausted a `SignedPreKey` fallback is used, so forward secrecy for those envelopes is limited to the selected prekey. An active server can substitute the identity key on first contact before the first manual comparison (TOFU); after pinning, a changed key is never silently overwritten and requires an explicit re-pin. The UI exposes three composed white figures (39 bits from `SHA-256` of the canonical JWK), a 12-character code and the full hex; they identify the identity key and are not a DTLS fingerprint. DTLS-fingerprint signing and verification functions are implemented and unit-tested, but the transport is not yet wired to attach them to WebRTC signalling in this revision; protection of the direct route against an active intermediary therefore remains limited. The device owner can still manually copy messages already received.

### 3. How content is protected: two routes

Native file transfer uses `zabor-chat-files-v1` (SCTP over DTLS). Each chunk's JSON header carries version/senderId/targetId/messageId/transferId/type/offset, prefixed with a four-byte big-endian header length. File bytes do not pass through SignalR. Name, size and SHA-256 travel in metadata on the regular protected control channel; local paths, cache names and savedPath are excluded from the wire format. SHA-256 checks received bytes against the announced hash; it neither substitutes for peer authentication nor adds forward secrecy. Automatic caching of incoming images (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp` up to 10 MiB) immediately on arrival and sending clipboard-pasted images (Ctrl+V, up to 16 MiB) use the same DTLS/SCTP channel and SHA-256 verification. Clearing a received image removes only the local cached copy and disables automatic re-download until explicitly requested by the user. Cached and independently saved copies receive no additional at-rest encryption.

Protection differs by route, and the difference is fundamental.

**Direct route (P2P).** The connection is established directly between participants over WebRTC. Content is protected by **WebRTC transport encryption (DTLS)**. No application-layer encryption is applied on this route: the application sends data over the WebRTC data channel and relies on the transport's own protection. A passive server that merely relays signalling messages does not see the content of a direct connection. However, DTLS fingerprints are negotiated through the signalling server and are not compared between participants out of band, so a server acting actively can substitute the connection parameters and act as a man in the middle (MITM); protection against active substitution on the direct route is limited (see section 4.7).

**Fallback route through the server (v1).** Where a direct connection is not established, packets are transmitted through the application server. Application-layer encryption v1 applies on this route; offline v2 envelopes are described in section 2.1:

1. Each user's device generates a long-term ECDH P-256 key pair. The public key is shared with the other participant; the private key never leaves the device.
2. A symmetric AES-GCM-256 key is derived from the ECDH shared secret and used to encrypt messages and control packets.
3. Trust in the other party's public key follows a **trust on first use** model: the key fingerprint is recorded on first contact, and any later change of fingerprint is treated as a sign of substitution and the packet is not accepted.

**A consequence the Controller states expressly:** ECDH key agreement and fingerprint checking apply to the **fallback route only**. On the direct route there is no application-layer key agreement, so this check does not protect it; WebRTC transport protection applies there instead. [docs/chat-data-flow.md](docs/chat-data-flow.md) records this correspondence, and [docs/compliance-checklist.md](docs/compliance-checklist.md) lists it as an open issue.

### 4. Limits of the protective properties

Beta uses a separate local `zabor-desktop-beta` profile with the same Electron `safeStorage` mechanism. Stable keys and trusted fingerprints are not transferred automatically. Compatibility of direct Rust/DPAPI import with the `safeStorage` format has not been established and such import is not enabled; testing uses separate accounts. Encryption algorithms and routes remain unchanged.

The Controller states these limitations expressly so that protection claims are not read more broadly than they are:

1. **The live v1 route has no forward secrecy.** The long-term key does not change from session to session; compromise of the private key, including full device access, allows decryption of previously intercepted messages. Offline v2 envelopes use X3DH-lite and delete the consumed OPK; when OPKs are exhausted, the `SignedPreKey` fallback retains this risk.
2. **In v1 the key is the direct ECDH shared secret**; in v2 the key is derived with `HKDF-SHA256`, salt `zabor-chat-v2-x3dh`, canonical identity info and envelope AAD.
3. **A trust on first use model is used.** In v2 participants can compare three figures, a 12-character code and SHA-256, and a changed pin requires explicit re-pinning; before the first manual comparison an active server can substitute the key on first contact.
4. **Local data protection depends on the operating system.** The messaging key and session data are encrypted with OS facilities; where the system does not provide them, protection is not applied.
5. **Metadata is not protected.** The Controller can see who exchanges messages with whom, when and in what volume (see section 3.3 of [PRIVACY.md](PRIVACY.md)).
6. **The fallback route uses the server.** Where a direct connection cannot be established, encrypted packets pass through the server, which sees metadata but not content.
7. **On the direct route the DTLS fingerprint is not verified outside the signalling channel, and in SFU mode the node forwards stream RTP packets.** WebRTC transport-key negotiation passes through the signalling server, and the interface provides no means for participants to compare fingerprints; therefore an active signalling server can act as a man in the middle (MITM) on the direct route, including the voice and video path. The three figures and 12-character code identify the identity key and do not replace DTLS-fingerprint verification, whose signature is not yet wired into signalling. In addition, when a screen share is watched by 3 or more active viewers (`>= 3`), the screen-share stream is routed through the Controller's SFU media node, which terminates the DTLS-SRTP transport connection from the streamer and re-encrypts RTP packets in volatile memory for each viewer (without recording or storage on the server).
8. **Offline envelopes carry encrypted metadata and text only.** File bytes are transferred only over P2P/DTLS while both participants are online; if the sender goes offline, the recipient sees “file unavailable — sender went offline” instead of waiting forever. The server can see metadata (sender, recipient, epoch, kind, size, time), and after envelope deletion on ACK/epoch rollover it may remain in technical logs within section 9 of [PRIVACY.md](PRIVACY.md).

### 5. Keys and their location

Normal sign-out does not clear locally stored trusted peer-key fingerprints. They remain available for verification after re-login and are removed when application data is explicitly cleared.

Private keys are generated and stored **exclusively on users' devices**. The Controller does not generate, receive, store or have any technical means of obtaining messaging encryption keys. No decryption facilities for message content exist on the server side.

The long-term identity key and private signed/one-time prekeys live on the device under DPAPI in `owners/<owner_id>/chat-identity.enc` and `chat-prekeys.enc`; public keys, signatures and fingerprints are held in the server `UserChatKeys` and `UserChatPreKeys` tables and local `trusted-keys.sqlite3`. A one-time public prekey is issued to a recipient at most once; after successful decryption its private part is removed. A UTC epoch change at 00:00:00Z on the 1st removes old `chat-YYYY-MM.sqlite3`, `chat-files/YYYY-MM/` and server envelopes from non-current epochs; `trusted-keys.sqlite3` survives. A PC administrator with profile access, a malicious process or a screenshot can see messages already displayed, while private keys and channels remain protected.

### 6. Build authenticity protection

Direct-call recovery checks the previous session identifier and the currently authenticated account. The identifier does not replace a password or add media encryption; after explicit termination it no longer permits resumption.

The application verifies build authenticity by transmitting a build signature to the server. The mechanism is described in [docs/client-attestation.md](docs/client-attestation.md). It exists to restrict access to the Controller's servers and is **not** a means of protecting message content.

### 7. Publicly available source code and export control

1. The application source code is distributed openly under the [GPL-3.0](LICENSE) license.
2. The cryptographic facilities described here are **not developed by the Controller**: the Web Crypto API provided by the runtime and native WebRTC facilities are used.
3. The Controller does not supply separate cryptographic software, does not provide communication encryption services, and does not carry out activities involving the maintenance of encryption facilities.
4. **The Controller is an individual and is not an FSB-licensed entity** for activities related to encryption (cryptographic) facilities. The use of cryptographic protection in an openly distributed application is assessed separately; see [docs/compliance-checklist.md](docs/compliance-checklist.md).

### 8. Vulnerability reports

For reporting weaknesses in cryptographic protection, see [SECURITY.md](SECURITY.md).

---

Copyright © 2026 vnkdevelop.
