# Карта данных чата и связи ZABOR / ZABOR chat and connection data map

> Редакция от 30 декабря 2026 года (ZABOR 4.0.1, `com.zabor.desktop`). Предыдущая редакция — от 28 декабря 2026 года.
> Техническое описание. Русская версия является основной.

Документ описывает, какие данные возникают при работе обмена сообщениями и связи, где они находятся, кому доступны и сколько хранятся. Он предназначен для внутреннего использования, для ответов на обращения пользователей и для подготовки ответов на запросы уполномоченных органов.

Соответствие коду проверяется при каждом изменении перечисленных файлов — см. раздел 6.

## 0. Актуальная схема офлайн-чата v2 (24 декабря 2026 года)

Сервер (.NET/PostgreSQL/SignalR) хранит публичные ключи `UserChatKeys`, публичные одноразовые `UserChatPreKeys` (не более 40 на пользователя) и временные `OfflineChatEnvelopes` с шифротекстом `version=2`, эпохой `YYYY-MM`, отправителем, получателем, видом пакета, публичным эфемерным ключом, идентификаторами prekey, размером и временем. Уникальность конверта обеспечивается `(RecipientId, SenderId, Epoch, EnvelopeId)`. `GetChatPublicKey` проверяет, что вызывающий — сам пользователь или взаимный друг, и атомарно удаляет один OPK либо возвращает fallback на `SignedPreKey`; для чтения ключа личности без списания OPK используется `GetChatIdentityKey`. `SendOfflineChatEnvelope` проверяет взаимную дружбу по актуальным данным, текущую UTC-эпоху, версию 2, размер до 32 КиБ и квоты 500/8 МиБ на получателя, 100/2 МиБ на пару и 2 ГиБ суммарно (допускает в том числе зашифрованные квитанции `read-through`); статусы `accepted`, `duplicate`, `rejected_epoch`, `rejected_auth`, `rejected_quota`, `rejected_size`, `disabled`. `FetchOfflineChatEnvelopes` берёт получателя только из соединения, ограничивает страницу 64 конвертами и 1 МиБ, возвращает курсор и не удаляет строки; `AckOfflineChatEnvelopes` удаляет не более 128 строк строго получателя. Фоновый `ChatEpochRolloverService` в `00:00:00Z` 1-го числа удаляет конверты чужой эпохи батчами по 5000 и рассылает `ChatEpochChanged`; все выборки, включая count/quota-агрегаты, фильтруют `Epoch = current`. `RemoveFriend` удаляет переписку пары, удаление аккаунта — ключи, prekey и отправленные/полученные конверты. Флаг `ZABOR_OFFLINE_CHAT_ENABLED` по умолчанию включён.

Клиент хранит данные по владельцу: `owners/<owner_id>/chat-identity.enc` (DPAPI, постоянный ключ личности), `owners/<owner_id>/chat-prekeys.enc` (DPAPI, закрытые signed/one-time prekey), `owners/<owner_id>/trusted-keys.sqlite3` (пины, публичные JWK и `chat_meta.chat_epoch`), `owners/<owner_id>/chat-YYYY-MM.sqlite3` (`WAL`, `synchronous=FULL`, `busy_timeout=2s`, поля `epoch`, `cleared_through_seq`) и `owners/<owner_id>/chat-files/YYYY-MM/`. Первый апгрейд очищает старые `chat.sqlite3` и общий `chat-files/`, затем записывает серверную эпоху. Переход вперёд завершает активные файловые операции, закрывает и удаляет старый файл/кэш, открывает новый и сохраняет trusted keys и внешние `savedPath`; переход назад игнорируется. Черновик в поле ввода UI остаётся. При расшифровании `AES-256-GCM` конверта `X3DH-lite` закрытая часть использованного OPK удаляется, после исчерпания остаётся fallback на `SignedPreKey`. Постоянный ключ личности не ротируется; смена закреплённого ключа не перезаписывается молча, а показывает три фигуры (39 бит), 12-значный код и SHA-256 и требует явной пере-привязки. Офлайн-конверт несёт только зашифрованный текст или метаданные файла (`file-meta`), без байтов файла; байты передаются только при одновременном онлайне по DTLS/SCTP. Входящие изображения (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp` до 10 МиБ) сразу при получении и доступном P2P/TURN-канале автоматически запрашиваются в локальный кэш `chat-files/YYYY-MM/` для мгновенного предпросмотра (без записи во внешнюю папку пользователя до явного действия «скачать»); очистка входящего изображения удаляет только локальный кэш, помечает `cacheCleared` и отключает повторную автозагрузку до ручного запроса (копия у отправителя сохраняется). Изображения, вставленные через Ctrl+V (до 16 МиБ), проходят тот же локальный staging и проверку сигнатуры перед отправкой. Tombs применяются до вставки сообщений, ACK отправляется после `synchronous=FULL` коммита, poison pills ACK-аются после обезличенного локального события; не полученная идентичность отправителя или обнаруженный `key_changed` не приводит к ACK — конверт остаётся на сервере до успешной синхронизации или явной пере-привязки. Пятисекундный `chat_watch` удалён; поток запускают вход/`ChatEpochChanged`, `UserJoined`, `OfflineChatEnvelopeAvailable` и открытие чата, P2P поднимается лениво. Подпись DTLS-отпечатка реализована и протестирована как функция, но привязка к WebRTC-сигнализации ещё не включена — это ограничение текущей редакции.

English: The server stores public `UserChatKeys`, public one-time `UserChatPreKeys` (max 40 per user) and temporary `OfflineChatEnvelopes` containing `version=2` ciphertext, UTC `YYYY-MM` epoch, sender, recipient, kind, ephemeral public key, prekey identifiers, size and time. A unique envelope is keyed by `(RecipientId, SenderId, Epoch, EnvelopeId)`. `GetChatPublicKey` permits only self or a mutual friend and atomically removes one OPK or falls back to `SignedPreKey`; read-only identity lookups use `GetChatIdentityKey` without consuming OPKs. `SendOfflineChatEnvelope` checks current mutual friendship, current UTC epoch, version 2, 32 KiB size and quotas of 500 envelopes/8 MiB per recipient, 100/2 MiB per pair and 2 GiB total (including encrypted `read-through` receipts); statuses are `accepted`, `duplicate`, `rejected_epoch`, `rejected_auth`, `rejected_quota`, `rejected_size`, `disabled`. `FetchOfflineChatEnvelopes` derives the recipient only from the connection, limits a page to 64 envelopes and 1 MiB, returns a cursor and deletes nothing; `AckOfflineChatEnvelopes` deletes at most 128 rows only for the recipient. `ChatEpochRolloverService` sweeps non-current envelopes in batches of 5000 at `00:00:00Z` on the first UTC day and sends `ChatEpochChanged`; every query, including count/quota aggregates, filters on the current epoch. `RemoveFriend` clears the pair's envelopes, account deletion clears keys, prekeys and envelopes. The client uses per-owner `chat-identity.enc` (DPAPI, long-term identity), `chat-prekeys.enc` (DPAPI, private signed/one-time prekeys), `trusted-keys.sqlite3` (pins, public JWKs and `chat_meta.chat_epoch`), `chat-YYYY-MM.sqlite3` (`WAL`, `synchronous=FULL`, `busy_timeout=2s`, `epoch`, `cleared_through_seq`) and `chat-files/YYYY-MM/`. Migration clears the legacy shared store once; a forward epoch switch drains file operations, closes/removes the old database and cache, opens the new epoch and preserves trusted keys and external `savedPath` copies; backward epochs are ignored. The UI input draft survives. Decrypting an `AES-256-GCM` `X3DH-lite` envelope removes the private part of a consumed OPK and keeps a signed-prekey fallback; the identity key is persistent. A changed pin is never silently overwritten: three figures (39 bits), a 12-character code and SHA-256 are shown and require explicit re-pinning. Offline envelopes carry encrypted text or file metadata only, never file bytes. Incoming images (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp` up to 10 MiB) are automatically requested into the local `chat-files/YYYY-MM/` cache immediately on arrival whenever P2P/TURN is available for instant inline preview (without writing to an external user folder until the user explicitly selects download); clearing an incoming image removes only the local cached copy, sets `cacheCleared`, and disables automatic re-download until explicitly requested (the sender's copy is preserved). Images pasted via Ctrl+V (up to 16 MiB) go through the same local staging and signature verification before transfer. Tombstones are applied before messages, ACK follows a `synchronous=FULL` commit and poison pills are ACKed after an anonymized local event; missing sender identity or a detected `key_changed` never ACKs an envelope, which remains on the server until successful sync or explicit re-pinning. The unconditional five-second `chat_watch` is removed; one-shot triggers are login/`ChatEpochChanged`, `UserJoined`, `OfflineChatEnvelopeAvailable` and opening a chat, with lazy P2P. DTLS-fingerprint signing is implemented and tested as a function but is not yet wired into WebRTC signalling; this is a limitation of this revision.

---

## 1. Общая схема

Официальная поставка ZABOR 4.0.1 (`com.zabor.desktop`, `C:\Program Files\ZABOR\ZABOR.exe`): original React → allowlisted Tauri IPC → original Rust Application → существующий HTTPS API/SignalR. Private-активация отсутствует; прямого подключения к серверной базе нет. Native-сессия/JWK защищены current-user DPAPI в `%APPDATA%\zabor-desktop-hybrid\native-profile`; WebView-кэш отделён в LOCALAPPDATA. Одноразовая автоматическая миграция из `%APPDATA%\zabor-desktop` удалена начиная с 4.0.1. История/TOFU/file metadata сохраняют прежнюю модель SQLite, без нового шифрования. Обычное удаление программы сохраняет профили; явное снятие флажка сохранения данных в установщике очищает только гибридный профиль. WebView2 bootstrapper при необходимости скачивает Runtime у Microsoft; пользовательские chat/media данные ему не передаются. Реальная полная и двухкомпьютерная приёмка остаётся pending, а не заменяется fixture-отчётами.

Official ZABOR 4.0.1 distribution (`com.zabor.desktop`, `C:\Program Files\ZABOR\ZABOR.exe`): original React → allowlisted Tauri IPC → original Rust Application → existing HTTPS API/SignalR. There is no private activation or direct server database connection. Native sessions/JWKs use current-user DPAPI under `%APPDATA%\zabor-desktop-hybrid\native-profile`; WebView cache is separate in LOCALAPPDATA. One-shot automatic migration from `%APPDATA%\zabor-desktop` has been removed starting in 4.0.1. History/TOFU/file metadata retain the existing SQLite model without new encryption. Regular uninstall preserves profiles; explicitly unchecking data retention in setup clears only the hybrid profile. When needed, the WebView2 bootstrapper downloads Runtime from Microsoft; no user chat/media data is passed to it. Full real/two-computer acceptance remains pending and cannot be replaced by fixture reports.

Текущий account/persistent fixture от 17 ноября: original React → allowlisted Tauri IPC
с owner/generation/peer/message проверками → единственный original Rust Application →
AuthClient/Hub/ChatEngine/ChatTransport/FileJobs/AchievementIo. Вошедшая сессия и JWK
находятся под current-user DPAPI, owner-separated SQLite сохраняет историю/TOFU/file
metadata в отдельном `zabor-desktop-hybrid-private/native-profile`; WebView-кэш отделён.
Fixture перенаправляет оба корня только в собственные marked temp directories, а
подготовленная private-конфигурация использует APPDATA/LOCALAPPDATA без stable import.
Resume вызывает исходный SessionIo без передачи сохранённого пароля/JWK в WebView;
обычное close сохраняет сессию, durable Logout очищает сессию после native joins,
сохраняя history/TOFU/external saved copies. Обычное закрытие сохраняет `session.enc`
даже при ожидающем ответа `SaveAudioSettings`. Для временного Windows-профиля приложение
дожидается завершения потока WebView2 и процесса браузера, привязанного к окну, прежде чем
удалить каталог. Если процесс не завершается в отведённое время, очистка сообщает об ошибке
и оставляет каталог. Постоянный кэш WebView переживает закрытие. Введённый в React пароль не исключается
из input/state самим IPC-контрактом. Эти маршруты тестируются только на synthetic
loopback; обычный startup, private NSIS и полная приёмка остаются незавершёнными.

Файловый путь: original native picker → retained Rust grant → original staging/cache
и защищённая metadata `{name,size,sha256}` → existing SCTP/DTLS file channel → exact
download/offset/size проверка → tracked native append/hash/flush/sync → exact native
join/current worker application → verified cache rename/SQLite → granted native save.
Wire-format и криптография не меняются. React не передаёт bytes/paths/grants; метки
`native-cache:`/`native-saved:` display-only. Отправка использует окно до 16 кадров
в полёте с точными упорядоченными receipt; исходящие tombstones удаления повторяются при
открытии чата, подключении собеседника и обмене ключами. Append/complete используют общий предел
восемь continuations, учитывая obsolete до exact join; original EventInbox ограничен
64 total events без дополнительной binary queue. Progress — исходная дробь `0..1`,
слабый native receipt и light IPC, не durable ACK или новый download authority.
Read polling/MarkRead остаются исходными операциями; stale receipt не подтверждает
новую сессию. Cancel/drop/timeout не освобождают retained ресурс до join; уже проверенная
внешняя сохранённая копия не удаляется ради позднего cancel. Begin/rename/SQLite и
прочие blocking paths остаются отдельными условиями; переполнение при передаче файлов
ещё не принято. История сообщений в `owners/<owner_id>/chat-YYYY-MM.sqlite3`
хранится до 00:00:00Z 1-го числа следующего UTC-месяца или удаления вручную; при открытии чата выполняется двусторонняя
сверка с историей собеседника, недоставленные сообщения повторяются из локальной очереди
с нарастающей паузой и сразу после появления собеседника в сети, а пакеты синхронизации
и удаления объединяются в ограниченные батчи. Native cache/history не шифруются на диске. Администратор ПК с доступом к профилю, вредоносный процесс или скриншот могут получить уже отображаемые данные. Подробности — в [current continuation](migration/hybrid-resume-2026-11-17.md).

Current account/persistent fixture of 17 November: original React → allowlisted Tauri
IPC validating owner/generation/peer/message → the single original Rust Application →
AuthClient/Hub/ChatEngine/ChatTransport/FileJobs/AchievementIo. Sessions/JWKs use current-user
DPAPI; owner-separated SQLite retains history/TOFU/file metadata in a separate
`zabor-desktop-hybrid-private/native-profile`, apart from WebView cache. The fixture redirects
both roots only into its own marked temporary directories; prepared private configuration
uses APPDATA/LOCALAPPDATA without stable import. Resume uses original SessionIo without
returning saved passwords/JWKs to WebView; normal close preserves sessions and durable Logout
clears them after native joins while retaining history/TOFU/external saved copies. Normal
close preserves `session.enc` even when `SaveAudioSettings` is awaiting a response. For a
temporary Windows profile, the app waits for the WebView2 window thread and its browser
process to exit before deleting the directory. If the process does not exit within the allotted
time, cleanup reports an error and leaves the directory. Persistent WebView cache survives closing. The
IPC contract does not remove entered passwords from React input/state. These routes are
synthetic-loopback tests, not complete normal startup, private NSIS or client acceptance.

Files follow original native picker → retained Rust grant → original staging/cache and
protected `{name,size,sha256}` metadata → existing SCTP/DTLS file channel → exact download/
offset/size validation → tracked native append/hash/flush/sync → exact join/current worker
application → verified cache rename/SQLite → granted native save. Wire format/cryptography
are unchanged. React supplies no bytes/paths/grants; cache/saved markers are display-only.
Sending uses a window of up to 16 frames in flight with exact ordered receipts; outgoing
deletion tombstones replay on chat open, peer connection and key exchange. Append/complete share eight continuations including obsolete work until exact join, and
EventInbox retains sixty-four total events without another binary queue. Progress is the
original `0..1` fraction, weak native receipt and light IPC, neither durable ACK nor new
download authority. Original Read polling/MarkRead remain; stale receipts authorize no new
session. Cancel/drop/timeout retains resources until join and does not delete a verified
external saved copy for late cancellation. Begin/rename/SQLite and other blocking paths
remain separate gates; file transfer overflow has not passed acceptance.
Message history in `owners/<owner_id>/chat-YYYY-MM.sqlite3` remains until 00:00:00Z on the 1st of the next UTC month or manual deletion; opening a chat runs a two-way reconciliation with the peer's history, undelivered messages retry from a local outbox with increasing backoff and immediately when the peer comes online, and sync/deletion packets are grouped into bounded batches. Native history/cache remain unencrypted at rest; a PC administrator with profile access, a malicious process or a screenshot can access data already displayed.
See [current continuation](migration/hybrid-resume-2026-11-17.md).

Явный `receiver-probe`: owned handle/title-validated fixture → исходный ScreenCapture →
три независимые same-machine MediaEngine RTC-пары → исходный VideoReceiver → до трёх
native latest RGBA slots → ZBRF v1 binary IPC → до трёх frontend cache frames → исходные
React StreamCard thumbnail/focus/fullscreen. Пустой binary poll не создаёт кадр. Hidden/
no-demand останавливает decoder subscriptions, не RTC peers; stop/close отзывает generation
и ждёт cleanup. Нет account/STUN/TURN/SFU servers, физических устройств, рабочих профилей,
chat/file/input operations. Host ICE может использовать локальные интерфейсы. Явный UI
harness записывает только временные synthetic screenshots и удаляет их/оба профиля;
production frame recording не добавлено. Опциональная capture instrumentation выводит
только bounded aggregate requests/callbacks/submissions/durations, без pixels. Это
отдельный debug-feature; обычный synthetic startup и production data flow не изменены.

Explicit receiver-probe: owned handle/title-validated fixture → original ScreenCapture →
three independent same-machine MediaEngine RTC pairs → original VideoReceiver → at most
three native latest RGBA slots → ZBRF v1 binary IPC → at most three frontend cache frames →
original React StreamCard thumbnail/focus/fullscreen. Empty polls invent no frame. Hidden/
no-demand stops decoder subscriptions, not RTC peers; stop/close retires the generation
and awaits cleanup. No account/STUN/TURN/SFU servers, physical devices, working profiles or
chat/file/input operations are involved. Host ICE may use local interfaces. The explicit
UI harness temporarily writes only synthetic screenshots and removes them/both profiles;
no production frame recording is added. Optional capture instrumentation reports bounded
aggregate requests/callbacks/submissions/durations, never pixels. This is a separate debug
feature; normal synthetic startup and production data flow are unchanged.

Отдельный `device-probe` после явного согласия: камера → исходный CameraCapture → native
decoder → размеры/счётчики → немедленное освобождение pixels; default-микрофон → исходный
WASAPI DeviceStream → MicProcessor process_shared(monitoring=true, network=false) →
счётчики/агрегатный peak → немедленное освобождение блока. Нет RTC peers, аудиопередачи,
воспроизведения, neural DSP, файлов записи, server login или чтения рабочих профилей/ключей.
Три двухсекундных цикла заканчиваются stop и ожиданием исходного native cleanup.
Перечисление устройств выводит только имена, не device identifiers. Это не запись/калибровка
и не приёмка hotplug/звонков; обычный UI startup не меняется.

Separate device-probe following explicit consent: camera → original CameraCapture → native
decoder → dimensions/counters → immediately discarded pixels; default microphone →
original WASAPI DeviceStream → MicProcessor process_shared(monitoring=true, network=false)
→ counters/aggregate peak → immediately discarded block. No RTC peers, audio submission,
playback, neural DSP, recording files, server login or working profile/key reads. Three
two-second cycles end with stop and awaited original cleanup. Device enumeration reports
names only, not identifiers. This is neither recording/calibration nor hotplug/call
acceptance; normal UI startup remains unchanged.

Явный feature-gated `media-bench`: отдельное owned fixture-окно с синтетическими пикселями
→ существующий `ScreenCapture` (BGRA/I420) → одна или три независимых пары существующего
`MediaEngine` на той же машине → native RTC video track → существующий `VideoReceiver`
→ ограниченный latest RGBA slot → счётчики/размеры/времена headless consumer. SDP/ICE
идут только в памяти, список ICE servers пуст; host ICE может использовать адреса
локальных интерфейсов. Это один тестовый источник, не production SFU при трёх зрителях.
Нет server login, камеры, микрофона, рабочих профилей/ключей, file payload или input lease.
Frame bytes не записываются в JSON или файл. Pause останавливает view subscriptions,
resume сохраняет RTC peers, stop отзывает frame leases и ждёт native cleanup. Метрики
одного процесса не являются full-app RSS/GPU или end-to-end capture-to-paint latency.
Fixture-профиль временный и удаляется после завершения собственных процессов; права
пользователей, серверные маршруты, криптография и retention опубликованного клиента
не меняются. Оптимизированный release benchmark не является опубликованным клиентом.

Explicit feature-gated media-bench: a dedicated owned synthetic fixture window → original
ScreenCapture (BGRA/I420) → one or three independent original MediaEngine pairs on the
same machine → native RTC video track → original VideoReceiver → bounded latest RGBA
slot → headless consumer counts/dimensions/timing. SDP/ICE stay in memory, with no ICE
servers configured; host ICE may use local-interface addresses. This is one fixture
source, not production SFU at three viewers. No account login, camera, microphone,
working profiles/keys, file payload or input lease is involved. Frame bytes are not
written to JSON/files. Pause stops view subscriptions, resume retains RTC peers, stop
retires frame leases and awaits native cleanup. Single-process metrics are not full-app
RSS/GPU or capture-to-paint latency. The fixture profile is temporary and deleted after
owned process retirement; published-client rights, server routes, cryptography and
retention remain unchanged. An optimized release benchmark is not a client release.

Дополнение `video-layout`: те же memory-only synthetic I420 → Rust decode → binary RGBA
показываются в прежних StreamCard thumbnail/focus/fullscreen и channel/call оболочках,
без JPEG/PNG-конвертации и фиктивных MediaStream. Presentation-сессия ограничена одним
in-flight read на stream, тремя одновременно и тремя cache frames; stop/switch и
generation guards не допускают позднее рисование. Метки channel/call — только fixture,
не серверное состояние. Native minimize дополняет browser visibility, оконный resize
имеет ограниченные размеры, input/cursor leases не выдаются. Браузерная raster-scale
эмуляция и синтетические screenshots относятся только к явному локальному test harness;
системный DPI и действующие серверные маршруты/криптография/retention не меняются.
Явный `hybrid:visual:compare` обслуживает reference frontend только на случайном
loopback HTTP-порту и запускает отдельный sandboxed Electron с fixtures и ограниченным
window/info preload. Рабочие профили, исходные сетевые engines, устройства и внешние
renderer-запросы не подключаются; диагностические файлы удаляются по умолчанию, профили
удаляются даже при `--keep-artifacts`. Это сравнение представления, не реальный чат/media.

Video-layout addendum: the same memory-only synthetic I420 → Rust decode → binary RGBA
is displayed inside original StreamCard thumbnail/focus/fullscreen and channel/call
wrappers without encoded thumbnails or fake MediaStreams. Presentation allows one
in-flight read per stream, three overall and three cached frames; stop/switch/generation
guards reject late drawing. Channel/call labels are fixtures, not server state. Native
minimize supplements browser visibility, window resize is bounded, and no input/cursor
lease is granted. Browser raster emulation and synthetic screenshots belong to the
explicit local test harness only; system DPI and existing server routes/cryptography/
retention are unchanged. Explicit hybrid:visual:compare serves the reference frontend
on a random loopback HTTP port and starts a separate sandboxed fixture-only Electron
with restricted window/info preload. Working profiles, original network engines,
devices and external renderer requests remain disconnected. Diagnostic files are
removed by default; profiles are removed even under --keep-artifacts. This compares
presentation, not real chat/media.

Гибридный React/Rust debug-прототип от 13 ноября 2026 года использует отдельный локальный WebView2 и требует `--ui-prototype`; исходные JS SignalR/WebRTC/chat/IndexedDB engines исключены из его сборки. Прикладные auth/chat/file/capture/RC операции отклоняются, данные аккаунта/канала синтетические, настоящие учётные данные вводить не следует. Пять прикладных команд ограничены локальным окном `main`: сведения о прототипе, оконные действия и start/frame/stop проверки видео. Кадры создаются синтетически в памяти, декодируются существующим Rust-модулем и идут в canvas как RGBA через бинарный IPC с заголовком версии/generation/stream/sequence/размера; это не P2P/SFU, не передача файлов и не видеозапись. Старые профили/ключи не читаются, импорта нет. WebView хранит только отдельный временный cache/browser state в `%LOCALAPPDATA%\Temp\opencode\zabor-hybrid-probe-*`; штатный выход проверяет удаление, аварийная очистка и собственные внешние обращения системного runtime ещё требуют приёмки. Криптография и действующие сроки хранения чата не меняются; прототип не выпущен.

The React/Rust hybrid debug prototype of 13 November 2026 uses an isolated local WebView2 and requires `--ui-prototype`; original JS SignalR/WebRTC/chat/IndexedDB engines are excluded from its build. Application auth/chat/file/capture/RC operations reject, account/channel data are synthetic, and real credentials should not be entered. Five application commands are scoped to the local `main` window: prototype information, window actions and video start/frame/stop. Frames are generated synthetically in memory, decoded by the existing Rust module and delivered to canvas as binary IPC RGBA with a version/generation/stream/sequence/size header; this is not P2P/SFU, file transfer or video recording. Previous profiles/keys are not read or imported. WebView uses an isolated temporary cache/browser-state directory under `%LOCALAPPDATA%\Temp\opencode\zabor-hybrid-probe-*`; normal exit checks deletion, while crash cleanup and the system runtime's own outbound requests still need acceptance. Existing cryptography and chat retention remain unchanged; this prototype is not released.

Дополнение native CLI от 9 ноября 2026 года: явный copy-import/recovery/rollback подключается только к отдельно одобренному server URL для свежего CheckUserExists/Login. Локальная история/файлы/identity экспортируются только из временного snapshot через independently approved helper и private zeroizing pipe; содержимое экспорта не отправляется серверу. Owner/key/consent проверяются независимо от export, процесс/Job/reader завершаются и registry drain наблюдается до удаления snapshot/публикации. Оригинал не меняется; rollback сохраняет полный beta в quarantine, штатный startup не принимает pending journal автоматически. Source-key/runtime/helper/whole-bundle provenance и реальная Chromium-приёмка остаются отдельными человеческими предпосылками; [native-import-command.md](migration/native-import-command.md).

Native CLI addendum of 9 November 2026: explicit copy-import/recovery/rollback connects only to a separately approved server URL for fresh CheckUserExists/Login. Local history/files/identity are exported only from a temporary snapshot through an independently approved helper and private zeroizing pipe; export contents are not sent to the server. Owner/key/consent are independent of export; original process/Job/reader retirement and registry drain precede snapshot deletion/publication. The original remains unchanged; rollback quarantines the complete beta, and normal startup never automatically accepts a pending journal. Source-key/runtime/helper/whole-bundle provenance and real Chromium acceptance remain separate human prerequisites; [native-import-command.md](migration/native-import-command.md).

Разрабатываемые native member/profile actions используют прежние SignalR-команды `GetChannelMembersList` (ID канала, ожидание до 6 с), `GetUserByUsername` (логин), `CallToChannel` (ID пользователя/канала и имя канала), `KickFromChannel` (ID канала/пользователя), `RemoveFriend` (ID пользователя) и `SendFriendRequest` (логин). Ответы action-команд подтверждаются только буквальным `true`. Зарегистрированные участники остаются отдельной UI-моделью и не пополняют roster или разрешения чата/RTC; optimistic kick/remove меняют только интерфейс до актуального серверного состояния. Кэш списков находится только в памяти: до 32 каналов, каждый ответ до 4096 пользователей и 2 МиБ JSON; отдельный кэш свежих профилей — до 100 профилей/15 с. Выход или смена владельца очищает кэши, закрытие/смена member-profile отменяет исходные запросы. Копирование логина вызывается пользователем, feedback — локальный; новые журналы, запись медиа и маршруты содержимого не добавлены. Hidden-achievement история принадлежит владельцу и сохраняется при выходе; production-публикация новых определений заблокирована до доказанного Windows metadata ordering, старые файлы/journal не восстанавливаются и не перезаписываются через этот неподтверждённый путь. Проверки synthetic/headless/loopback не означают crash-durability или полной клиентской приёмки.

The developing native member/profile actions use the existing SignalR commands `GetChannelMembersList` (channel ID, up to six seconds), `GetUserByUsername` (username), `CallToChannel` (user/channel IDs and channel name), `KickFromChannel` (channel/user IDs), `RemoveFriend` (user ID), and `SendFriendRequest` (username). Action responses require literal `true`. Registered members remain a separate UI model and do not grant roster/chat/RTC permissions; optimistic kick/removal changes only the interface pending authoritative server state. Member-list caches are memory-only: up to 32 channels, each response limited to 4096 users and 2 MiB JSON; the separate fresh-profile cache retains up to 100 profiles for 15 seconds. Sign-out or owner replacement clears caches, and closing/replacing a member profile cancels its original requests. Username copying is user initiated and feedback is local; no new logs, media recording, or content routes are added. Hidden-achievement history is owner-bound and retained on sign-out; production publication of new definitions is blocked until Windows metadata ordering is proven, without recovering or overwriting previous files/journals through that unverified path. Synthetic/headless/loopback checks do not establish crash durability or complete client acceptance.

В native profile UI принятый снимок обычного или member-профиля целиком определяет последнее присутствие, включая отсутствие времени; fallback к старому timestamp не восстанавливает скрытые сервером сведения. Исходящий friend-request отображается по выбранному/свежему/кэшированному профилю текущего владельца, не подменяя незавершённый исходный запрос. Invite проверяет установленный VoiceSession.channel под исходным voice-ticket, а не поле login-user или UI; успешный post-Join Invite пока требует отдельной original-worker проверки. Новые команды, поля серверных payload и хранилища не добавлены.

In the native profile UI, the accepted ordinary/member profile snapshot controls last-presence display as a whole, including a missing timestamp; fallback to an older timestamp does not restore server-redacted information. Outgoing friend-request status follows the current owner's selected/fresh/cached profile without replacing an unfinished original request. Invite checks the installed VoiceSession.channel under the original voice ticket, not login-user or UI fields; successful post-Join Invite still needs a separate original-worker check. No commands, server-payload fields, or stores are added.

Native audio preferences применяются к shared controls сразу; local JSON writer и server sync независимы и используют bounded latest-wins snapshot. `SaveAudioSettings` получает один JSON string argument, не PCM/файлы; session epoch и owner не дают старому ACK подтвердить новый снимок. Local-only `nativeAudioSync` сохраняет owner/pending для восстановления после перезапуска и исключён из server payload. Language и unknown settings сохраняются. Relay-only читается при создании VoiceSession/ChatTransport; старые peers не пересоздаются и скрытие IP/анонимность не гарантируются. Полная UI/mic-test/physical acceptance остаётся отдельной незавершённой проверкой.

Native audio preferences apply immediately to shared controls; independent local JSON and server-sync tasks retain bounded latest-wins snapshots. `SaveAudioSettings` takes one JSON string, not PCM or files; session/owner guards prevent an old ACK from acknowledging new preferences. Local-only `nativeAudioSync` stores owner/pending state for restart recovery and is excluded from the server payload. Language and unknown settings are preserved. Relay-only is read when constructing VoiceSession/ChatTransport; existing peers are not rebuilt and IP hiding/anonymity is not guaranteed. Complete UI/microphone-test/physical acceptance remains unfinished.

Mic-test ядро и функциональная Slint-панель подключены к общему NativeAudio/VoiceSession/shell runtime и проверены локально. Settings-modal MonitorLease сохраняется при tab hide вместе с clip, hide приостанавливает playback; close/disable/logout очищают buffer и отменяют local preparation. Record/play/pause/seek/retake и local meter работают вне worker network FIFO, preview/interaction fixtures используют inert factory без физических endpoints. `MicProcessor::process_shared` возвращает local float tap после existing gain/peak отдельно от restricted network PCM. Без active voice lease PCM/speaking не передаются и не публикуются; final submission проверяется под коротким voice-generation lock после DSP, activation reset исключает local-only preroll. Локальная запись дополнительно проверяет capture epoch/input route непосредственно перед `MicTest::capture`. `MicTest` сохраняет один memory-only5s Float32 buffer; local output/global gain независимы от remote deafen/peer gain/focus. Cursor и суммарный AEC reverse обновляются только после успешного WASAPI write на текущем output session/route. Voice stop отзывает lease/subscriptions, не active local test; app/logout reset отменяет всё, idle release — 10s без demand. Pending start остаётся единственным до возврата owning factory даже после cancel/deadline. Новых files/serde/hub/RTC routes для clip нет. Exact visual/motion, local processor-health/recovery, physical/full acceptance ещё нужны; отмена не прерывает in-flight OS COM/write.

The microphone-test core and functional Slint panel are wired to the shared NativeAudio/VoiceSession/shell runtime and checked locally. The settings-modal MonitorLease and clip survive tab hiding, which pauses playback; close/disable/logout clears the buffer and cancels local preparation. Record/play/pause/seek/retake and the local meter bypass the worker network FIFO; preview/interaction fixtures use an inert factory without physical endpoints. `MicProcessor::process_shared` returns the local float tap after the existing gain/peak stage separately from restricted network PCM. Without an active voice lease, no PCM or speaking is transmitted/published; final submission holds a short voice-generation lock after DSP, and activation resets local-only preroll. Local capture rechecks capture epoch/input route immediately before `MicTest::capture`. The clip remains one memory-only five-second Float32 buffer; local output/global gain are independent of remote deafen, peer gain and focus. Cursor and combined AEC reverse advance only after a successful WASAPI write on the current output session/route. Voice stop revokes its lease/subscriptions, not an active local test; app/logout reset cancels everything, with a ten-second no-demand idle release. A pending start remains unique until its owning factory returns, including after cancellation/deadline. No file, serialization, hub or RTC route is added for the clip. Exact visual/motion, local processor-health/recovery, physical/full acceptance remain pending; cancellation cannot interrupt in-flight OS COM calls or writes.

WASAPI device runtime теперь переоткрывает только выбранный input/output endpoint на прежнем owning thread; `NativeAudioSource`, media track, peer subscriptions и mixer остаются прежними. Input/output selection epochs не позволяют старому маршруту отправлять PCM после смены настройки; output restart отзывает queued PCM и AEC reverse, не удаляя peer lanes. Endpoint inventory сверяется каждые 500 мс, явный selection — на каждом цикле; event stall 2 с запускает восстановление. Backoff 250–2000 мс, окно потери 30 с; непрерывные короткие отказы не сбрасывают deadline. После исчерпания окна существующий audio-failure workflow завершает voice session с явной ошибкой. Неизвестный browser ID временно использует default endpoint, original selection/profile не меняется. Устройства проверяются синтетически, физическая hotplug/AEC/latency-приёмка и settings/mic-test UI ещё нужны.

WASAPI device runtime reopens only the affected input/output endpoint on its existing owning thread; NativeAudioSource, media track, peer subscriptions and mixer remain stable. Input/output selection epochs reject PCM from superseded routes; output restart invalidates queued PCM/AEC reverse without deleting peer lanes. Inventory is reconciled every 500 ms and explicit selections every cycle; a 2-second event stall triggers recovery. Backoff is 250–2000 ms with a 30-second loss window; repeated short failures do not reset the deadline. Exhaustion uses the existing explicit voice-session audio-failure path. Unknown browser IDs temporarily use the default endpoint without changing the original selection/profile. Checks are synthetic; physical hotplug/AEC/latency acceptance and settings/microphone-test UI remain unfinished.

Нативные DSP/VAD-адаптеры подключены к VoiceSession/shell: owning-thread WASAPI → 480 mono samples/48 kHz → DSP → NativeAudioSource без дополнительной capture-очереди → libwebrtc. Received audio → bounded NativeAudioStream → peer-lifetime AudioLane → AudioMixer → WASAPI; AEC reverse пополняется после успешной записи устройства. Mute/deafen/moderation и capture/playback epochs отбрасывают устаревшие кадры; voice stop отзывает subscriptions и network lease, shared device threads сохраняются при local demand и освобождаются после idle grace или app/logout reset. Runtime reset DFN3 клонирует исходное состояние с сохранением compiled plans на том же потоке, без повторной компиляции модели. Это кодовая интеграция и локальные испытания, не физическая или полная UI-приёмка: devices/hotplug/mic-test и outer WebAudio/4x peak-guard parity ещё требуют завершения. Модели вычисляются локально, телеметрия ONNX Runtime отключена. Подготовка сборки получает только публичные модели/библиотеки по HTTPS с проверкой закреплённых хешей. Пользовательский звук не передаётся этим источникам, аудиозапись на диск не добавляется; маршруты, шифрование и хранение чата/файлов не изменяются.

Native DSP/VAD adapters are wired to VoiceSession/shell: owning-thread WASAPI → 480 mono samples/48 kHz → DSP → unbuffered NativeAudioSource → libwebrtc. Received audio → bounded NativeAudioStream → peer-lifetime AudioLane → AudioMixer → WASAPI; AEC reverse is appended after successful device writes. Mute/deafen/moderation and capture/playback epochs discard stale frames; voice stop revokes subscriptions/network lease, while shared device threads survive local demand and release after idle grace or app/logout reset. DFN3 runtime reset clones its initial state, retaining compiled plans on the owning thread without recompiling the model. This is code integration/local testing, not physical or complete UI acceptance: devices/hotplug/mic-test and outer WebAudio/4x peak-guard parity remain unfinished. Model inference is local and ONNX Runtime telemetry is disabled. Build preparation obtains only public models/libraries over HTTPS and checks pinned hashes. User audio is not sent to those sources, no audio recording to disk is added, and chat/file routes, encryption and retention are unchanged.

В Hybrid ультрарежим обходит DSP микрофона и запрашивает 10 мс для голосового Opus, если это допускает собеседник. При переключении режима устройства захвата и вывода переоткрываются на своих потоках без пересоздания соединения. На совместимых устройствах ультрарежим запрашивает минимальный период WASAPI в общем режиме, при отказе доступен стандартный путь. Захват по-прежнему передаёт в libwebrtc блоки PCM по 10 мс. В ультрарежиме вывод держит до двух периодов в пределах доступного буфера; голосовая очередь оставляет до 20 мс или больше, если этого требует буфер устройства. У голоса целевой максимум Opus — 64 кбит/с с учётом меньшего лимита собеседника. Обычный режим сохраняет выбранный DSP: усиление перед моделью ограничивается по пику всего блока, а результат шумоподавления использует усиление и решение о речи того же блока. Буфер звука трансляции не использует голосовой лимит. Эти величины описывают отдельные этапы, а не сквозную задержку между устройствами.

In Hybrid, ultra mode bypasses microphone DSP and requests 10 ms voice Opus packets if the peer allows it. Switching modes reopens capture and playback on their owning threads without recreating the connection. On compatible devices, ultra mode requests the minimum WASAPI shared-mode period with a standard-path fallback. Capture still submits 10 ms PCM blocks to libwebrtc. In ultra mode, playback queues up to two periods within the available device buffer; the voice mixer retains up to 20 ms, or more when the device buffer requires it. Voice Opus targets up to 64 kbps, subject to any lower peer limit. Normal mode retains the selected DSP: peak headroom is applied to the whole input block, and denoiser output uses the gain and speech decision for the corresponding block. Stream audio does not use the voice queue cap. These figures describe individual stages rather than device-to-device latency.

RNNoise получает 480 моноотсчётов на 48 кГц в шкале PCM16, DeepFilterNet3 — нормализованный блок `1×480` на 48 кГц. Выбирается один шумодав; задержка по импульсу — 20 мс для RNNoise и 30 мс для DeepFilterNet3. В умном режиме Silero получает сигнал до шумодава, после фильтрации и децимации до 16 кГц: окно из 512 отсчётов, 64 отсчёта контекста и рекуррентное состояние. Вероятность управляет гейтом и не заменяет аудио. При выключенном анализаторе децимация и оценка периодичности не выполняются. Окно принятия решения составляет 240 мс с Silero или 10 мс только с шумодавом; SmartGate дополнительно буферизует 20 мс на выходе. Опциональный AEC использует сигнал воспроизведения как опорный. Его ФВЧ, отдельный фильтр гула 70 Гц и встроенный ФВЧ RNNoise частично перекрываются по частотам; их влияние на речь и шумоподавление требует отдельного сравнения.

RNNoise receives 480 mono samples at 48 kHz scaled to PCM16; DeepFilterNet3 receives a normalized `1×480` block at 48 kHz. Only one denoiser is selected; the measured impulse delay is 20 ms for RNNoise and 30 ms for DeepFilterNet3. In smart mode, Silero uses the filtered pre-denoiser signal decimated to 16 kHz: a 512-sample window, 64 context samples and recurrent state. Its probability drives the gate rather than replacing audio. Decimation and pitch estimation are skipped when the analyzer is off. Decision lookahead is 240 ms with Silero or 10 ms with denoising alone; SmartGate adds 20 ms of output buffering. Optional echo cancellation uses the render signal as its reverse reference. Its high-pass filter, the separate 70 Hz rumble filter and RNNoise's built-in high-pass filter cover some of the same frequencies; their effect on speech and noise suppression requires separate comparison.

Подготовка native build использует content-addressed кэш tarballs.nixos.org для RNNoise, media.xiph.org как резервный источник, NuGet и PyPI для runtime/build libraries. Источники видят сетевой адрес среды сборки, но не пользовательские данные. Оба RNNoise sources проверяются по одному SHA-256/размеру; C sources выбраны из той же ревизии, что использует существующий WASM. Модели и эти исходники не создают новый маршрут голоса/чата/файлов.

Native build preparation uses the tarballs.nixos.org content-addressed RNNoise cache, media.xiph.org as a fallback, and NuGet/PyPI for runtime/build libraries. Sources see the build environment's network address, not user data. Both RNNoise sources must match the same SHA-256/length; the C sources are selected from the existing WASM revision. Models and these sources add no new voice/chat/file route.

В ветке `rust/native-client` Slint-оболочка связана с SignalR JSON/WebSocket, авторизацией `CheckUserExists`/`Login`/`Register`, каналами, друзьями и native libwebrtc. Профиль `zabor-desktop-native-beta` хранит сессию/JWK под current-user DPAPI (`ZNS1`, контекст `zabor-native-v1`), настройки в JSON, историю/TOFU в owner/epoch SQLite. Текст и control packets используют DTLS/SCTP `zabor-chat-v1` с сигнализацией `zabor-chat:` либо P-256/AES-GCM fallback `SendChatRelay`/`ReceiveChatRelay`. История разделена по владельцу в `owners/<owner_id>/chat-YYYY-MM.sqlite3` и хранится до 00:00:00Z 1-го числа следующего UTC-месяца; при смене эпохи старый файл и кэш удаляются, а trusted keys сохраняются. При открытии чата выполняется сверка с историей собеседника, очередь недоставленных сообщений повторяется с нарастающей паузой и сразу после появления собеседника в сети; выход сохраняет историю/TOFU. Администратор ПК, вредоносный процесс или скриншот могут увидеть уже отображаемые сообщения. Импорт старого профиля остаётся отдельной незавершённой частью.

Нативные файлы соединены end-to-end: выбор/перетаскивание → подтверждение → фоновый staging с сохранением оригинала → metadata `{name,size,sha256}` → `file-request` → DTLS/SCTP `zabor-chat-files-v1` → проверка offset/размера/SHA-256 → кэш → атомарная копия в выбранное место. Локальные source/storedName/savedPath не передаются в metadata; файл не отправляется байтами через SignalR. До 20 вложений за выбор, до восьми одновременных приёмов/отправок; очереди ограничены. Ошибка канала, отмена, удаление друга и 30-секундный простой завершают приём с очисткой `.part`. Повтор начинается заново. Сохранение file metadata не перезаписывает ACK/read. При старте восстанавливается состояние прерванных загрузок и очищаются именованные служебные partial files. File-deletion tombstones сохраняются в SQLite и передаются пакетами `sync-deletions` при синхронизации. Показ внешней сохранённой копии использует проводник; очистка кэша не удаляет эту копию. Локальные проверки включают реальную передачу 2 MiB через два native SCTP peer, контроль целостности/отмены/повтора и атомарное сохранение.

In `rust/native-client`, the Slint shell is connected to SignalR JSON/WebSocket, `CheckUserExists`/`Login`/`Register`, channels, friends and native libwebrtc. The `zabor-desktop-native-beta` profile stores sessions/JWKs under current-user DPAPI (`ZNS1`, `zabor-native-v1` context), JSON settings and SQLite history/TOFU. Text/control packets use DTLS/SCTP `zabor-chat-v1` with `zabor-chat:` signaling or the P-256/AES-GCM `SendChatRelay`/`ReceiveChatRelay` fallback. History is owner-partitioned in `owners/<owner_id>/chat-YYYY-MM.sqlite3` and retained until 00:00:00Z on the 1st of the next UTC month; an epoch change removes the old file and cache while trusted keys survive. Opening a chat reconciles it with the peer's history, undelivered messages retry with increasing backoff and immediately when the peer comes online, and sign-out retains history/TOFU. A PC administrator, malicious process or screenshot can access messages already displayed. Legacy-profile import remains a separate unfinished component.

Native files are wired end-to-end: picker/drop → confirmation → background staging preserving the original → `{name,size,sha256}` metadata → `file-request` → DTLS/SCTP `zabor-chat-files-v1` → offset/size/SHA-256 validation → cache → atomic copy to the chosen destination. Local source/storedName/savedPath never enter transmitted metadata; SignalR does not carry file bytes. Selection permits up to 20 attachments and up to eight simultaneous receives/sends; queues are bounded. Channel failure, cancellation, friend removal and a 30-second stall terminate downloads and clean up `.part` files. Retry restarts from the beginning. Updating file metadata preserves ACK/read receipts. Startup recovers interrupted-download state and cleans named internal partial files. SQLite file-deletion tombstones remain local and replay in `sync-deletions` batches during synchronization. External saved copies are revealed in Explorer and are not removed by cache cleanup. Local checks include a real 2 MiB transfer between two native SCTP peers, integrity/cancel/retry handling and atomic saving.

В Hybrid перетаскивание в область чата открывает исходное окно подтверждения; React получает имена и одноразовый идентификатор выбора, а Rust разрешает чтение только для того же поколения сессии и собеседника после подтверждения. Кнопка со скрепкой использует системный диалог. Между Hybrid и обновлённым Electron запрос объявляет `receiveCredit: 1`: подтверждения привязаны к файловому каналу, участникам, сообщению, передаче и позиции. Подтверждение блока отправляется после записи, а подтверждение завершения — после проверки целостности. Старые Electron-клиенты без подтверждений могут обмениваться файлами по прежнему протоколу с обновлённым Electron; Hybrid требует поддержку подтверждений.

In Hybrid, dropping onto the chat opens the original confirmation dialog. React receives names and a one-time selection ID; Rust admits reads for the same session generation and peer only after confirmation. The paperclip still opens the system picker. Between Hybrid and updated Electron, requests advertise `receiveCredit: 1`; receipts are bound to the file channel, participants, message, transfer and position. A chunk is acknowledged after writing, and completion is acknowledged after integrity checks. Updated Electron retains the legacy file protocol with older Electron clients; Hybrid requires receive receipts.

Клиентская beta может выполнять voicing autocorrelation в собственном Rust WASM-модуле внутри AudioWorklet. Используются те же 512-sample pitch ring, f32 storage/f64 accumulation и прежние кадры/пороги; доступен legacy fallback и запуск `--legacy-dsp`. Это не меняет маршруты голоса/чата/файлов, шифрование, server state или retention. UI и Electron не заменяются. Beta installer/update channel отделены от stable; новые stable installers не удаляют beta-профиль и не создают временную вторую копию истории.

Client beta may run voicing autocorrelation in its own Rust WASM module inside the existing AudioWorklet. The same 512-sample pitch ring, f32 storage/f64 accumulation and existing frames/thresholds are retained, with legacy fallback and a `--legacy-dsp` comparison mode. Voice/chat/file routes, encryption, server state and retention are unchanged. UI/Electron are not replaced. Beta installation/update channels are separate from stable; new stable installers do not remove the beta profile or create a temporary second history copy.

```
Отправитель                     Сервер Оператора                  Получатель
  |                                   |                                |
  |-- сигнализация (кто, кому) ------>|<---- сигнализация -------------|
  |                                   |                                |
  |=========== прямое соединение WebRTC (P2P) ========================>|
  |            защита транспорта DTLS, прикладного шифрования нет      |
  |                                                                     |
  |        при невозможности прямого соединения (чат):                 |
  |-- AES-GCM-256 (ключ по ECDH P-256) через сервер (SignalR) -------->|
  |        сервер видит метаданные, содержимого не видит                |
  |                                                                     |
  |        трансляция экрана при 3 и более активных зрителях (SFU):     |
  |-- WebRTC (DTLS-SRTP, 1 поток) --->|=== WebRTC (DTLS-SRTP) ========>|
  |        транзитная пересылка RTP в памяти узла SFU без хранения     |
```

Различие маршрутов принципиально: прикладное шифрование AES-GCM с ключом, выведенным по ECDH, применяется **только** при передаче сообщений чата через сервер. Прямое соединение защищено транспортным шифрованием WebRTC (DTLS). Пассивному серверу содержимое недоступно на обоих маршрутах, но механизмы разные, и проверка отпечатка ключа защищает только резервный маршрут; на прямом маршруте отпечаток DTLS согласуется через сервер сигнализации и вне канала не сверяется, поэтому активный сервер способен выступить посредником (MITM) — см. [CRYPTO-NOTICE.md](../CRYPTO-NOTICE.md), п. 4.7.

Ретрансляция (TURN) применяется, когда прямое соединение невозможно: трафик идёт через ретранслирующий узел, который технически видит сетевые адреса участников.

Для **трансляции экрана** (видео и системный звук стрима) применяется гибридная схема: при 1–2 активных зрителях поток передаётся напрямую (P2P), а при подключении 3-го и последующих активных зрителей (`>= 3`) автоматически переключается на селективную пересылку через серверный медиа-узел Оператора (**SFU**). При снижении числа активных зрителей до 1–2 раздача автоматически возвращается в P2P. Узел SFU расшифровывает транспортный пакет DTLS-SRTP от стримера и перешифровывает его в транспортные соединения DTLS-SRTP зрителей непосредственно в оперативной памяти (без декодирования видео/аудио и без записи на диск). Голосовая связь микрофонов всегда остаётся в режиме P2P.

---

## 2. Что обрабатывается на сервере Оператора

| Данные | Наличие | Назначение | Срок хранения |
| --- | --- | --- | --- |
| Пара участников обмена (кто с кем) | Да | Доставка сообщений | Определяется конфигурацией сервера |
| Время и порядковые номера сообщений | Да | Упорядочивание, синхронизация | Определяется конфигурацией сервера |
| Состояние доставки и прочтения | Да | Отображение статусов | Определяется конфигурацией сервера |
| Размер и контрольная сумма файла | Да | Проверка целостности передачи | Определяется конфигурацией сервера |
| Публичные ключи переписки, подписи, отпечатки и публичные prekey | Да | Проверка подписи, X3DH-lite, выдача одноразового prekey | До удаления аккаунта или замены ключа |
| Зашифрованные офлайн-конверты (`OfflineChatEnvelopes`) | Шифротекст и публичные параметры; без открытого текста и байтов файлов | Доставка, когда получатель офлайн | До ACK получателя или очистки при смене UTC-эпохи |
| Содержимое сообщений | **Нет** | — | — |
| Содержимое файлов | **Нет** | — | — |
| Голос (микрофон) | **Нет** | — | — |
| Трансляция экрана (видео и звук стрима) | **Транзит в ОЗУ (при >= 3 зрителях)** | Селективная раздача одного входящего потока нескольким зрителям через узел SFU | **Не хранится** (пересылается в оперативной памяти на лету, запись отсутствует) |
| Закрытые ключи шифрования переписки | **Нет** | — | — |

Технические журналы подключений (версия и канал сборки, время подключения, результат проверки подписи, сетевой адрес) ведутся отдельно от обмена сообщениями. Сервер также ведёт технические журналы событий голосовых каналов и трансляций: идентификатор учётной записи и канала, эпоха потока, медиа-узел SFU, результат публикации или подписки и время события; содержимое медиа в журналы не попадает.

---

## 3. Что хранится на устройстве пользователя

Beta устанавливает `userData` и `sessionData` в отдельный профиль `zabor-desktop-beta` до получения single-instance lock и до чтения настроек. В нём находятся собственные IndexedDB, `chat-files`, настройки, сессия и `chat-identity.enc`; stable-профиль не открывается и не копируется автоматически. Beta-установщик использует отдельные appId, executable, ярлыки и ключ автозапуска; очистка данных ограничена beta-профилем текущего пользователя. Импорт/обратное слияние ещё не включены. Тесты используют отдельные аккаунты: раздельные профили не меняют серверное соответствие user → primary connection.

Beta sets `userData` and `sessionData` to a separate `zabor-desktop-beta` profile before obtaining the single-instance lock or reading settings. It holds its own IndexedDB, `chat-files`, settings, session and `chat-identity.enc`; stable is neither opened nor copied automatically. The beta installer uses separate appId, executable, shortcuts and autostart entry; data clearing is limited to the current user's beta profile. Import/reverse merging is not enabled yet. Tests use separate accounts: profile separation does not change the server's user → primary connection mapping.

Актуально для Hybrid/native с 24 декабря 2026 года: история находится в `owners/<owner_id>/chat-YYYY-MM.sqlite3` и удаляется при переходе на следующую UTC-эпоху, а не по 14-суточному таймеру; файловый кэш — в `owners/<owner_id>/chat-files/YYYY-MM/`, внешние `savedPath` не затрагиваются. `trusted-keys.sqlite3`, `chat-identity.enc` и `chat-prekeys.enc` сохраняются между эпохами; закрытые prekey защищены DPAPI. Таблица ниже сохраняет исторические сведения об Electron beta и предыдущих этапах.

| Данные | Место | Срок | Удаляется |
| --- | --- | --- | --- |
| История сообщений (Electron beta) | `IndexedDB`, база `zabor-chat-v1`, хранилище `messages` | 14 суток от создания сообщения | Автоматически, фоновая очистка раз в час и при запуске; командой «очистить чат» |
| История сообщений (Hybrid/native) | `owners/<owner_id>/chat-YYYY-MM.sqlite3` | До 00:00:00Z 1-го числа следующего UTC-месяца либо удаления вручную | При смене UTC-эпохи, удалении сообщения/чата, очистке данных приложения |
| Полученные файлы | `owners/<owner_id>/chat-files/YYYY-MM/`; внешние `savedPath` не удаляются | До смены UTC-эпохи либо удаления вручную | При смене UTC-эпохи, «очистить файл», удалении сообщения, очистке чата, очистке данных приложения |
| Ключ шифрования переписки (закрытый) | `owners/<owner_id>/chat-identity.enc` и `chat-prekeys.enc` под DPAPI | До удаления данных приложения | Вместе с данными приложения |
| Отпечатки и публичные ключи собеседников | `owners/<owner_id>/trusted-keys.sqlite3` (SHA-256 hex и JWK) | До очистки данных приложения; переживают смену эпохи | Вместе с данными приложения |
| Очередь отложенных удалений | таблицы `deleted_messages`/`file_deletions` в epoch-базе | До доставки/подтверждения или смены эпохи | При успешной синхронизации и очистке эпохи |
| Отметки о прочтении, состояние соединений | локальное хранилище и состояние приложения | В пределах сессии | При выходе из учётной записи |
| Данные сессии | `session.enc` | До выхода из учётной записи | При выходе |

В Hybrid/native ключ переписки и данные сессии защищены current-user DPAPI (`ZNS1`, контекст `zabor-native-v1`); в исторической Electron beta использовался `safeStorage`. Если операционная система не предоставляет шифрование, запись ключа не производится.

Выход из учётной записи (логаут) удаляет только данные сессии (`session.enc`) и очищает состояние приложения в памяти (открытые соединения, отметки о прочтении). История сообщений и полученные файлы при логауте **не удаляются** и сохраняются между входами. В Hybrid/native история SQLite и файловый кэш живут в owner/epoch-путях `owners/<owner_id>/chat-YYYY-MM.sqlite3` и `chat-files/YYYY-MM/`; при смене UTC-эпохи активные файловые операции завершаются, старые файлы закрываются и удаляются (при `StorageLocked` эпоха ставится в очередь подчистки на следующий запуск), открывается новая база, а `trusted-keys.sqlite3` и внешние `savedPath` сохраняются. При открытии чата история сверяется с собеседником, недоставленные сообщения остаются в локальной очереди и отправляются после появления собеседника в сети; пакеты синхронизации и удаления передаются ограниченными батчами. Electron beta с `IndexedDB` и 14-суточной очисткой остаётся историческим форматом и в основной сборке не используется.

---

## 4. Маршруты соединения

Обычный выход сохраняет также локальные отпечатки доверенных ключей собеседников: повторный вход не должен сбрасывать проверку ранее принятого ключа. Normal sign-out also retains trusted peer-key fingerprints: re-login must not reset verification of a previously accepted key.

Различаются состояния маршрутизации, определяемые приложением:

| Маршрут | Как обозначается | Защита содержимого | Что видит сервер |
| --- | --- | --- | --- |
| Прямое соединение | `p2p` | Транспортное шифрование WebRTC (DTLS / DTLS-SRTP) | Только сигнализацию: кто с кем устанавливает соединение |
| Ретрансляция | `turn` | Транспортное шифрование WebRTC (DTLS / DTLS-SRTP) | Сетевые адреса участников через ретранслирующий узел |
| Резервный маршрут через сервер (чат) | `signalr` | AES-GCM-256, ключ выведен по ECDH P-256 | Метаданные обмена; содержимое зашифровано и серверу недоступно |
| Офлайн-доставка | `offline` | `version=2`: X3DH-lite + HKDF-SHA256 + AES-256-GCM с AAD | Метаданные конверта и шифротекст до ACK/смены UTC-эпохи; открытого текста и байтов файлов нет |
| Селективная пересылка стрима (при >= 3 зрителях) | `sfu` | Транспортное шифрование WebRTC (DTLS-SRTP) на участках «стример — узел SFU» и «узел SFU — зритель» | Сетевые адреса стримера и зрителей; пакеты RTP проходят через оперативную память узла SFU для раздачи без записи и декодирования |

Приложение прибегает к резервному маршруту чата автоматически, если прямое соединение не установлено в течение 1,5 секунды. Принудительный режим «только ретрансляция» включается настройкой `zabor_relay_only_ice` и исключает прямое соединение.

Для трансляции экрана переключение на маршрут `sfu` происходит автоматически, когда количество активных зрителей достигает 3 и более (`>= 3`), и возвращается на `p2p` (или `turn`), когда активных зрителей остаётся 2 или меньше (`<= 2`).

Порог считает активных зрителей стрима в голосовом канале; микрофоны и личные звонки не переводятся на SFU. Публикация и подписки сериализуются, ответы SDP допускают серверное поле `sdp`. Для отключения прямого потока конкретному зрителю требуется подтверждение первого видеокадра (`SfuViewerReady` / `StreamViewerSfuReady`); до этого маршруты могут существовать параллельно. Для управляющего зрителя сохраняется P2P, при отказе SFU используется P2P/TURN. Для полного подтверждения готовности нужны обновлённые клиент и backend; смешанные версии могут сохранять параллельную передачу. Поколения SFU-сессий возрастают при повторном запуске, чтобы отложенная команда старой сессии не закрывала новую комнату.

При выходе отменяются незавершённые загрузки и ожидания отправки файлов, но история IndexedDB и завершённые файлы сохраняются. Подтверждение сохранения сообщения ожидает завершения транзакции IndexedDB, а не только успеха отдельного запроса. Загрузка истории привязана к владельцу и поколению сессии и объединяется с сообщениями, пришедшими во время чтения. Одна передача файла использует один выбранный канал данных; повторный запрос файла из истории остаётся доступен, пока исходная копия есть у отправителя.

The threshold counts active viewers in a voice channel; microphone audio and direct calls do not move to SFU. Publish and subscribe operations are serialized, and SDP replies accept the server's `sdp` field. Disabling a viewer's direct stream requires first-video-frame confirmation (`SfuViewerReady` / `StreamViewerSfuReady`); routes may coexist until then. A controlling viewer retains P2P, and SFU failure falls back to P2P/TURN. Full readiness confirmation requires updated client and backend versions; mixed versions may keep parallel transmission. SFU generations increase across restarts so delayed commands from an older session cannot close a new room.

Sign-out cancels unfinished downloads and blocked file sends but retains IndexedDB history and completed files. Message persistence waits for transaction completion, not merely request success. History loading is bound to the owner and session generation and merges messages received during the read. Each file transfer uses one selected data channel; files remain re-requestable from history while the sender retains the source copy. The “clear chat” action removes the local conversation history and file cache and sends the other participant deletion packets for delivered messages; the other client removes its copies and cached files while independently saved external copies remain untouched. Local message/file deletion tombstones replay in `sync-deletions` batches of at most 16 IDs per kind on chat open, peer connection, key exchange and synchronization. Image previews read the locally cached file (up to 8 MiB) into interface memory without new files, logs or network routes. Undelivered messages and service acknowledgements retry over the existing encrypted channel or fallback route with increasing backoff and immediately when the peer comes online; missing history messages are sent in `sync-messages` batches.

Службы установления соединений: по умолчанию используются внешние службы STUN, а параметры ретрансляции и адреса медиа-узлов SFU выдаются сервером приложения. Внешние службы STUN технически получают сетевые адреса участников.

Личный звонок получает идентификатор восстановления только при объявленной поддержке обоих клиентов (`EnableCallResume`). После разрыва используются `LoginAndResume` и `ResumeCall`, проверяющие учётную запись, прежнюю пару и ограничение 45 секунд. При завершении, обычном входе без намерения возобновления или истечении срока запись недействительна; фоновая очистка освобождает состояние. Идентификатор находится только в памяти и не записывается в историю чата или `session.enc`.

Просматриваемое видео проверяется по росту `framesDecoded`: сначала запрашивается ключевой кадр, затем при продолжении остановки выполняется восстановление ICE либо возврат с SFU на P2P. Управление окном использует его текущие физические границы, управление экраном — границы выбранного монитора; ввод при недоступном источнике отклоняется. Запрос и подтверждение управления различаются в протоколе версии 2; одновременные противоположные роли на одном устройстве не захватывают системный ввод друг у друга.

В Hybrid системные курсоры ведущего не подменяются. Сворачивание главного окна ведущего само по себе сохраняет действующий сеанс управления и отдельный индикатор. Сворачивание самого захваченного окна или потеря им фокуса освобождает удерживаемые удалённые клавиши и кнопки и блокирует новый ввод в это окно до восстановления фокуса. После сворачивания окна зрителя или потери им фокуса требуется новый явный захват с актуальным кадром.

В гибридном клиенте ответ `JoinChannel` подтверждает участие в канале до согласования WebRTC. При обрыве SignalR клиент повторно аутентифицируется и пытается войти в подтверждённый канал. Отказ `JoinChannel` по лимиту частоты оставляет текущее соединение SignalR открытым. Сервер объединяет ожидающие полные снимки состояния каналов и отправляет их по одному.

После подтверждения перехода в другой канал Hybrid сохраняет открытое аудиоустройство и завершает захват, подписки и удалённое управление предыдущего канала. Выбор источника ожидает привязки к подтверждённому каналу. Команда из предыдущего входа в канал не может остановить новый стрим, даже после возврата в тот же канал.

Direct calls receive a recovery identifier only when both clients advertise support (`EnableCallResume`). `LoginAndResume` and `ResumeCall` check the authenticated account, previous pair and 45-second limit. Explicit termination, a normal login without resume intent, or expiry invalidates the entry; background cleanup releases the state. The identifier is memory-only and is not stored in chat history or `session.enc`.

Watched video is checked for progress in `framesDecoded`: a keyframe is requested first; a continuing stall triggers ICE recovery or a switch from SFU to P2P. Window control uses current physical window bounds, screen control uses the selected monitor bounds, and input is rejected when the source is unavailable. Control protocol v2 distinguishes requests from acceptance and arbitrates opposite roles on the same device.

Hybrid leaves the host's system cursors intact. Minimizing the host's main window on its own preserves the active control session and its separate indicator. Minimizing the captured window itself or moving focus away from it releases held remote keys and buttons and blocks new input to that window until focus returns. If the viewer window is minimized or loses focus, the viewer must explicitly recapture control with a current frame.

In the hybrid client, the `JoinChannel` response confirms channel membership before WebRTC negotiation. If SignalR disconnects, the client reauthenticates and attempts to rejoin the confirmed channel. A rate-limited `JoinChannel` response keeps the existing SignalR connection open. The server coalesces pending full channel-state snapshots and sends them one at a time.

When a switch to another channel is confirmed, Hybrid keeps the audio device open and retires capture, subscriptions, and remote control from the previous channel. The source picker waits for the confirmed channel's view. A command from an earlier visit cannot stop a new stream, even after returning to the same channel.

---

## 5. Передача файлов

| Параметр | Значение |
| --- | --- |
| Предельный размер файла | Не ограничен приложением; ограничен свободным местом на устройствах участников |
| Размер блока передачи | чтение с диска блоками до 8 МБ, отправка кадрами до 192 КБ с окном до 16 кадров в полёте (размер кадра ограничивается согласованным `maxMessageSize` канала данных), сборка у получателя блоками до 4 МБ перед записью на диск |
| Проверка целостности | SHA-256, сверяется у получателя |
| Хранение у получателя | `owners/<owner_id>/chat-files/YYYY-MM/` до 00:00:00Z 1-го числа следующего UTC-месяца или удаления вручную; внешние копии `savedPath` сохраняются |
| Пересылка файла третьему лицу | Не предусмотрена: файл сохраняется локально и передаётся повторно только по запросу из истории |
| Содержимое файла на сервере | Отсутствует |

Если отправитель удалил файл (или файл у него недоступен), получателю показывается пометка «файл удалён отправителем», а локальный кэш копии у получателя очищается; отдельно сохранённая получателем копия при этом остаётся нетронутой. Пока файл есть у отправителя, получатель может запросить его повторно из истории.

Команда «очистить чат» удаляет локальную историю переписки и кэш её файлов на устройстве пользователя и отправляет собеседнику служебные пакеты удаления для уже переданных сообщений; клиент собеседника удаляет свои копии сообщений и кэш файлов. Самостоятельно сохранённые пользователями внешние копии файлов не удаляются. Служебные отметки `message-delete` и `file-delete` сохраняются локально и передаются пакетами `sync-deletions` (не более 16 идентификаторов каждого вида в пакете) при открытии чата, подключении собеседника, обмене ключами и синхронизации, в том числе после временного отсутствия связи. Недоставленные сообщения и служебные подтверждения повторяются по существующему зашифрованному каналу или резервному маршруту с нарастающей паузой и сразу после появления собеседника в сети; недостающие сообщения истории передаются пакетами `sync-messages`. Предпросмотр изображений читает уже сохранённую локальную копию файла (до 10 МиБ) в память интерфейса и не создаёт новых файлов, журналов или сетевых маршрутов.

С 24 декабря 2026 года исходящий файловый кадр ограничивается `min(192 KiB, negotiatedMaxMessageSize - header)`: лимит берётся из `a=max-message-size` строго в секции `m=application` удалённого SCTP SDP, а длина заголовка — из фактически закодированного `ChunkHeader` с максимальным offset. При `header >= negotiatedMaxMessageSize` передача завершается ошибкой без отправки слишком большого кадра. Если negotiated-лимит отсутствует или равен нулю, используется fallback 64 KiB по RFC 8841 §5. Отмена/удаление/rollover освобождают слоты `download_operations`, кредиты и временные файлы после точного `ChatIo::finish()`. Если получатель офлайн, `file-meta` уходит зашифрованным офлайн-конвертом без байтов; при выходе отправителя неподтверждённые входящие предложения без локальной копии переводятся в `sender-offline` и показывают «файл недоступен — отправитель вышел». Превью читаются последовательно от новых к старым, проверяют лимит 10 MiB до чтения и освобождают `blob:` URL при смене чата/размонтировании и смене эпохи.

### 5.1. Нативный голосовой тракт ULL (`zabor-ultra-voice-v2` и `udp-adpcm-2ms`, 28 декабря 2026 года)

В режиме ультранизкой задержки (ULL) нативный клиент отправляет голос кадрами `IMA-ADPCM 4-bit` (`2,0 мс`, `96` сэмплов) либо CELT-Opus (`2,5 / 5 / 10 мс`) с 12-байтным заголовком поверх неупорядоченного канала данных WebRTC `zabor-ultra-voice-v2` (id `4244`, DTLS/SCTP, при `relay_only` — строго через TURN). При выключенном `relay_only` клиенты дополнительно согласуют поверх этого DTLS-канала прямой зашифрованный UDP-транспорт `udp-adpcm-2ms` (эфемерный ECDH P-256, `HKDF-SHA256`, `AES-256-GCM`, детерминированные направленные nonce, 64-битное окно защиты от повтора, подпись `UDP_SETUP` ключом `ChatIdentity` ECDSA P-256 с предварительной подгрузкой `GetChatPublicKey` (`1500 мс`) для защиты уже закреплённых собеседников от MITM и downgrade, маскирование первых 10 байт заголовка через `HMAC-SHA256` без скрытия размеров и ритма пакетов, STUN-обнаружение `srflx` по уже настроенным серверам, DSCP EF и `PING/PONG`-контроль здоровья каждые `1000 мс`). При недоступности прямого UDP или потере ответа `> 2500 мс` отправка немедленно возвращается на `dc-adpcm-2ms`, а при тайм-ауте/тяжёлых потерях — на `10 мс` WebRTC RTP. Отправка выполняется напрямую из MMCSS-потока захвата WASAPI (Zero-Hop TX). Входящий буфер джиттера (`2–120 мс`, перцентильный P90 с микро-подстройкой темпа `±1,5–1,8%` и LPC-маскированием опозданий с косинусным кроссфейдом восстановления) хранится только в оперативной памяти и очищается при смене `capture_epoch`; локальные метрики (включая `min_period`, P2P RTT и тип маршрута без IP) пишутся в `%LOCALAPPDATA%\zabor-desktop-hybrid\logs\audio_pipeline.log`.

English: In ultra-low latency (ULL) mode, the native client sends voice as `IMA-ADPCM 4-bit` (`2.0 ms`, `96` samples) or CELT-Opus (`2.5 / 5 / 10 ms`) frames with a 12-byte header over the unordered WebRTC data channel `zabor-ultra-voice-v2` (id `4244`, DTLS/SCTP; strictly over TURN when `relay_only` is enabled). When `relay_only` is disabled, clients additionally negotiate over that DTLS channel a direct encrypted UDP transport `udp-adpcm-2ms` (ephemeral P-256 ECDH, `HKDF-SHA256`, `AES-256-GCM`, deterministic directional nonces, 64-bit replay window, `ChatIdentity` P-256 ECDSA signature on `UDP_SETUP` with `1500 ms` `GetChatPublicKey` prefetch blocking MITM and unsigned downgrades for already-pinned peers, `HMAC-SHA256` masking of the first 10 header bytes without disguising packet sizes or cadence, STUN `srflx` discovery over the existing servers, DSCP EF and `1000 ms` `PING/PONG` health probes). If direct UDP is unavailable or silent for `> 2500 ms`, sending immediately falls back to `dc-adpcm-2ms`, and on timeout/severe loss to `10 ms` WebRTC RTP. Transmission runs directly from the MMCSS WASAPI capture thread (Zero-Hop TX). The incoming jitter buffer (`2–120 ms`, P90 percentile estimator with imperceptible `±1.5–1.8%` drift tuning and order-8 LPC late-packet concealment with raised-cosine recovery crossfade) lives solely in RAM and flushes on `capture_epoch` changes; local metrics (including `min_period`, P2P RTT and route kind without IP addresses) write to `%LOCALAPPDATA%\zabor-desktop-hybrid\logs\audio_pipeline.log`.

---

## 6. Обязанность синхронизации документа с кодом

Документ считается **устаревшим и вводящим в заблуждение**, если изменены перечисленные ниже файлы, но настоящий документ не обновлён:

| Файл | Что фиксирует документ |
| --- | --- |
| `src/renderer/src/chat/chatDb.ts` | Название базы, хранилища, срок хранения 14 суток (Electron beta) |
| `rust/crates/zabor-native/src/chat_store.rs`, `chat.rs`, `chat_storage.rs`, `chat_offline.rs`, `shell.rs` | Owner/epoch-хранилище `chat-YYYY-MM.sqlite3`, месячная UTC-очистка 00:00:00Z, trusted-keys, X3DH-lite/prekey, офлайн-очередь и ACK, single-flight/jitter синхронизации, локальная очередь недоставленных сообщений и backoff |
| `src/renderer/src/chat/chatCrypto.ts` | Алгоритмы ECDH P-256 и AES-GCM-256, место хранения ключа |
| `src/renderer/src/services/chatPeer.ts` | Маршруты и их защита, резервный режим, пределы размеров, отпечатки ключей, срок хранения |
| `src/renderer/src/services/webrtc.ts` | Состав служб STUN и TURN для голосовой связи, гибридная маршрутизация трансляции экрана (P2P при 1–2 зрителях и SFU при 3 и более зрителях) |
| `src/renderer/src/services/signalr.ts` | Сигнализация, выдача параметров ретрансляции, сигнализация переключения P2P/SFU, резервная передача |
| `src/main/chatFiles.ts` | Место и правила хранения файлов на диске |
| `src/main/index.ts` | Шифрование ключа переписки и данных сессии, размер ограничения |
| `src-tauri/src/main.rs`, `src-tauri/src/video_probe.rs`, `src-tauri/src/frame_packet.rs`, `src-tauri/tauri.conf.json` | Границы локального debug-прототипа, bounded variable-dimension binary contract, синтетические кадры и временный WebView-профиль |
| `src-tauri/src/media_receiver_probe.rs`, `scripts/hybrid/media-benchmark.cjs`, `scripts/hybrid/capture-fixture.cjs` | Owned fixture capture/RTC/receiver, bounded latest slots, optional source/fixture counters, process sampling и cleanup; не full-app или paint acceptance |
| `src-tauri/src/receiver_session.rs`, `src-tauri/src/video_mode.rs`, `scripts/hybrid/receiver-smoke.cjs` | Opt-in native receiver → original React cards, empty binary polls, visibility/demand pause, generation cancellation и awaited cleanup |
| `rust/crates/zabor-native/src/screen.rs` | Opt-in aggregate capture requests/callbacks/submission durations; без pixel logging |
| `src-tauri/src/local_device_probe.rs`, `rust/crates/zabor-native/src/camera.rs` | Явно разрешённые локальные камера/WASAPI checks без медиаотправки/записей, original capture/decoder/processor и ожидание cleanup |
| `src/renderer/src/hybrid/`, `scripts/hybrid/prototype-build.mjs` | Исключение JS engines и отказ неподключённых функций в прототипе |

Изменение перечисленных файлов в части **хранения данных, шифрования, маршрутизации и сроков** требует одновременного обновления:

- [PRIVACY.md](../PRIVACY.md) — разделы 3.3, 4, 6;
- [CRYPTO-NOTICE.md](../CRYPTO-NOTICE.md) — разделы 2–4;
- [TERMS.md](../TERMS.md) — разделы 5, 7;
- настоящего документа.

---

Copyright © 2026 vnkdevelop.
