# Условия использования сервиса ZABOR / ZABOR Terms of Service

> Редакция от 28 декабря 2026 года. Предыдущая редакция — от 25 декабря 2026 года.
> Русская версия является основной и имеет преимущественную силу при расхождении с переводом.
> The Russian version is authoritative; the English translation follows below.
>
> Связанные документы, являющиеся неотъемлемой частью Условий: [PRIVACY.md](PRIVACY.md), [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md), [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md), [TRADEMARK.md](TRADEMARK.md).
>
> Related documents forming an integral part of these Terms: [PRIVACY.md](PRIVACY.md), [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md), [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md), [TRADEMARK.md](TRADEMARK.md).

---

## Русская версия

### 1. Общие положения

Настоящие условия (**«Условия»**) регулируют использование **сервиса ZABOR** — серверной инфраструктуры, обеспечивающей регистрацию пользователей, обмен сигнальными сообщениями, голосовые каналы, звонки и синхронизацию состояния (**«Сервис»**).

Сервис предоставляется физическим лицом — vnkdevelop (**«Оператор»**), безвозмездно.

#### 1.1. Что Условия регулируют, а что нет

Это принципиальное разграничение:

- Условия регулируют **доступ к Сервису**, то есть к серверам Оператора.
- Условия **не ограничивают** и не могут ограничивать ваши права на программное обеспечение ZABOR, предоставленные лицензией [GPL-3.0](LICENSE). Право использовать, изучать, изменять и распространять код сохраняется за вами в полном объёме независимо от согласия с настоящими Условиями.

Оператор не обязан предоставлять доступ к своим серверам кому-либо: лицензия GPL-3.0 распространяется на программу, а не на инфраструктуру Оператора. Отказ в доступе к Сервису не является ограничением прав по GPL-3.0.

### 2. Принятие условий

Использование Сервиса, включая создание учётной записи и подключение приложения к серверу, означает согласие с Условиями. Если вы не согласны — не используйте Сервис; вы по-прежнему можете использовать приложение с собственным сервером.

Использовать Сервис могут лица, достигшие 14 лет. Лица от 14 до 18 лет используют Сервис с согласия законных представителей. Возраст документально не проверяется; ограничение является условием использования, а не технической мерой. Требования к содержимому, передаваемому через Сервис, установлены в [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md), который является неотъемлемой частью Условий.

### 3. Учётная запись

1. При регистрации вы указываете имя пользователя и пароль. Вы отвечаете за сохранность пароля и за все действия, совершённые под вашей учётной записью.
2. Запрещено передавать доступ к учётной записи третьим лицам и регистрировать учётные записи автоматизированными средствами.
3. Оператор вправе отказать в регистрации имени, вводящего в заблуждение относительно принадлежности к Оператору либо нарушающего права третьих лиц.

### 4. Требования к клиентскому приложению

Это ключевой раздел. Он не ограничивает ваше право изменять код — он определяет, какие подключения принимает сервер Оператора.

1. К Сервису допускаются **только официальные сборки** приложения ZABOR, распространяемые Оператором через страницу [Releases](https://github.com/vnkdevelop/zabor-desktop/releases).
2. Официальные сборки при подключении передают серверу **подпись сборки**. Сервер проверяет её и вправе отклонить соединение при отсутствии либо недействительности подписи. Технические детали описаны в [docs/client-attestation.md](docs/client-attestation.md).
3. Запрещается подключать к Сервису:
   - самостоятельно собранные, изменённые и переупакованные сборки приложения;
   - форки и производные версии;
   - сторонние клиенты и программные средства, реализующие протокол Сервиса.
4. Запрещается обходить, отключать, подделывать и воспроизводить механизм проверки подписи сборки, а также извлекать для этих целей ключи из официальных сборок.
5. **Форки и производные версии обязаны использовать собственный серверный бэкенд.** Исходный код приложения открыт, и вы вправе развернуть собственный сервер; подключение производной версии к серверу Оператора не допускается.
6. Оператор вправе устанавливать минимальную поддерживаемую версию приложения и отклонять соединения устаревших версий, когда это необходимо для работоспособности и безопасности Сервиса.

Пункты 1–4 являются условиями доступа к инфраструктуре Оператора и не являются дополнительными ограничениями в смысле раздела 7 GPL-3.0 применительно к программе.

### 5. Запрещённые действия

При использовании Сервиса запрещается:

1. создавать чрезмерную нагрузку, проводить атаки на отказ в обслуживании, сканировать инфраструктуру, эксплуатировать уязвимости;
2. получать несанкционированный доступ к учётным записям и данным других пользователей;
3. рассылать спам, осуществлять массовые автоматизированные обращения, использовать Сервис для ботнетов и автоматизированного накопления учётных записей;
4. размещать и передавать материалы, распространение которых запрещено законом, а также материалы, нарушающие права третьих лиц;
5. осуществлять травлю, угрозы, преследование и умышленное создание помех связи другим пользователям;
6. записывать разговоры других участников без их согласия, когда такое согласие требуется по закону;
7. использовать Сервис для коммерческой перепродажи доступа без согласия Оператора;
8. выдавать себя за Оператора либо за официальную поддержку ZABOR;
9. передавать файлы и материалы, запрещённые разделом 2 [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md);
10. предлагать для включения в приложение материалы, не соответствующие разделу 3 и разделу 7 [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md).
11. обходить лимиты офлайн-очереди, эпохи и размера конверта, подделывать идентификаторы отправителя/получателя или использовать серверные ключи и конверты для массовой рассылки и иной нагрузки, не предусмотренной доставкой переписки.

Ответственность за содержимое, передаваемое через Сервис, несёт пользователь, его передавший. Оператор не осуществляет предварительную проверку содержимого: сообщения и файлы передаются в зашифрованном виде и Оператору недоступны, как указано в разделе 7.

### 6. Модерация и прекращение доступа

1. Оператор вправе ограничить, приостановить или прекратить доступ к Сервису при нарушении Условий — включая нарушение раздела 4 — без предварительного уведомления, если это необходимо для защиты Сервиса и его пользователей.
2. Оператор вправе применять серверные ограничения: отключение микрофона, исключение из канала, ограничение частоты запросов.
3. Оператор не обязан обосновывать решения о блокировке и восстанавливать доступ, но рассматривает обращения через [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues).

### 7. Данные пользователей

Официальная сборка ZABOR 4.0.0 (`com.zabor.desktop`, гибридный стек Tauri + Rust) устанавливается для всех пользователей в `C:\Program Files\ZABOR\ZABOR.exe` и использует обычный аккаунт и существующий серверный API без private-активации. При обновлении с Electron 3.7.1 и предыдущих тестовых гибридных сборок установщик удаляет прежние бинарные установки, сохраняя локальные данные (если пользователь явно не снял флажок сохранения данных), а при первом запуске выполняется одноразовый перенос сессии, настроек и ключа чата из `%APPDATA%\zabor-desktop` (см. PRIVACY.md). Установщик при необходимости устанавливает Microsoft WebView2 через bootstrapper; требуется интернет.

С 24 декабря 2026 года для офлайн-доставки сервер обрабатывает публичные ключи переписки, публичные одноразовые prekey и временные зашифрованные конверты `OfflineChatEnvelopes`; их состав и сроки описаны в разделах 3.3, 4, 6 и 9 [PRIVACY.md](PRIVACY.md). Конверт удаляется после подтверждения получателя и при смене UTC-эпохи; до подтверждения сервер видит его метаданные, но не открытый текст и не байты файлов. На устройстве история и файловый кэш организованы по UTC-эпохам `chat-YYYY-MM.sqlite3` и `chat-files/YYYY-MM/`; входящие изображения до 8 МиБ могут автоматически кэшироваться в `chat-files/YYYY-MM/` для предпросмотра (без сохранения во внешнюю папку до явного действия пользователя), а изображения из буфера обмена (Ctrl+V, до 16 МиБ) отправляются как обычные файлы. При переходе на новую эпоху предыдущие локальные файлы удаляются, а `trusted-keys.sqlite3` сохраняется. Пользователь по-прежнему не может рассчитывать на восстановление удалённого содержимого Оператором или на отмену уже скопированных собеседником данных.

Официальный установщик 4.0.0 использует фиксированную папку `%ProgramFiles%\ZABOR` (`C:\Program Files\ZABOR`), идентификатор `com.zabor.desktop` и автообновление через `ZABOR-Setup-<version>-x64.exe` и манифест `zabor-hybrid-manifest.json` с повышением прав. Установщик совместим с тихим обновлением Electron 3.7.1 (`/S --updated --keep-app-data --force-run`). Данные профиля описаны отдельно в [PRIVACY.md](PRIVACY.md). Для передачи файлов между Hybrid и Electron клиент Electron должен поддерживать подтверждения приёма в файловом канале WebRTC.

Уточнение гибридной разработки от 17 ноября: account/persistent fixture подключает
оригинальные React-действия к исходным Rust-модулям аккаунта, настроек, голосового
управления, чата, файлов и достижений только в собственном синтетическом стенде.
Отдельный hybrid-private namespace, native DPAPI/SQLite, resume и durable Logout
описаны в разделе 6 PRIVACY.md. Обычное закрытие окна сохраняет данные входа в постоянном
профиле. Явный выход удаляет сохранённую сессию и сохраняет историю/доверенные ключи/внешние
сохранённые файлы; in-flight запись ожидается до точного завершения и не выдаётся
за ранний результат отмены. Эти механизмы не меняют обязательства разделов 5, 7, 8,
допуск к Сервису по разделу 4 или ограничения криптографии. Prototype/debug EXE,
частично подключённый интерфейс и успешные scoped тесты не являются готовым
private NSIS или обновлением stable 3.7.1. Переполнение файловой очереди, cleanup,
полные live/physical/isolated условия ещё требуют завершения; непрошедшие проверки
не переписываются как успешные. Исторические описания ниже относятся к своим этапам.

Явный `receiver-probe` от 14 ноября выводит owned synthetic fixture через исходный native RTC/VideoReceiver и локальный binary IPC в React-карточки. Обычный startup не изменён; серверный вход, устройства и рабочие данные не подключены. Временные synthetic screenshots создаёт только явный UI harness и удаляет после проверки. Этот developer-режим и агрегатные capture timings не означают полной приёмки приложения, не меняют допуск к Сервису, права пользователей, хранение данных или условия выпуска.

Явный `device-probe` от 14 ноября допускает ограниченные локальные проверки камеры/микрофона только после отдельного согласия пользователя, без серверов, отправки медиа, записей и рабочих профилей. Этот developer-инструмент не включает устройства при обычном запуске и не меняет условия допуска к Сервису, права пользователей или обязательства хранения данных. Локальные тесты не являются выпуском клиента или полной приёмкой звонков/калибровки.

Отдельный `media-bench` от 13 ноября 2026 года проверяет захват синтетического fixture-окна через существующий native WebRTC/VideoReceiver на одной машине, без серверного входа, камеры, микрофона или рабочих профилей. Изображения остаются в памяти; локальный отчёт содержит только ограниченные диагностические метрики. Release-сборка этого headless инструмента не является выпуском клиента, не изменяет допуск к серверам из раздела 4 или обязательства разделов 5, 7 и 8. Наличие loopback capture/receiver теста не означает приёмку реальных звонков, устройств, данных, интерфейса или установщика.

Дополнение native-разработки от 9 ноября 2026 года: отдельный CLI copy-import/recovery/rollback требует явного согласия на точное действие, независимого входа в аккаунт и подтверждения source-key/runtime/helper/всего bundle; он не меняет ограничения допуска к серверам из раздела 4. Подключение к серверу и его влияние на presence/primary connection требуют отдельного разрешения; успешный экспорт не является доказательством владельца. Оригинальный профиль сохраняется, rollback только помещает полный native beta в quarantine без обратного слияния или удаления. Этот локально синтетически проверяемый код не означает опубликованный импорт, совместимость реального Chromium или полную приёмку клиента; [команды и предпосылки](docs/migration/native-import-command.md).

Нативные аудио/DSP-адаптеры и ограниченный микшер подключены к голосовым сессиям разрабатываемого клиента и проходят локальные испытания; физическая приёмка, hotplug и полная совместимость ещё не завершены. Они не являются модерацией содержимого, не добавляют запись голоса на сервер или диск и не изменяют права пользователей, возрастные ограничения либо лицензию продукта. Их наличие не означает готовности или публикации native beta.

Смена и восстановление WASAPI-маршрута реализованы в коде с сохранением DSP/RTC-треков, системным default fallback без изменения выбранного ID и ограниченными повторами. Этот синтетически проверяемый механизм не означает физическую приёмку hotplug/AEC или готовность интерфейса настроек и mic-test.

Нативные настройки звука, громкость отдельных пользователей и привязанное к сессии сохранение добавлены в разрабатываемый клиент, но ещё требуют полной проверки интерфейса и совместимости. Relay-only применяется к новым RTC-соединениям; уже созданные соединения требуют перезапуска для полного применения. Эта настройка не является обещанием анонимности и не изменяет условия обработки данных, права пользователей или готовность релиза.

Локальный тест микрофона разрабатывается отдельно от полной готовности клиента: звук хранится только в одном пятисекундном буфере памяти, а локальное прослушивание не отменяет сетевые ограничения mute/deafen. Общий аудиопоток и функциональная Slint-панель подключены и проверены локально; точная visual/motion, processor-health, физическая и полная приёмка остаются незавершёнными. Наличие ядра, runtime, панели и локальных проверок не означает публикации клиента или изменения прав пользователей.

Дополнение native-разработки от 12 ноября 2026 года: параметры рабочего стола (запуск вместе с Windows и сворачивание в системный трей) хранятся только в локальном профиле native beta и в реестре текущего пользователя, серверу не передаются и не расширяют разделы 3.1 и 7 [PRIVACY.md](PRIVACY.md). Смена пароля и удаление учётной записи в интерфейсе используют существующие серверные команды `UpdateUserPassword` и `DeleteMyAccount` без новых полей и маршрутов; удаление по-прежнему требует подтверждения пользователя и прекращает серверные сессии учётной записи. Наличие системного трея, автозапуска и этих действий в коде не означает завершённой физической или визуальной приёмки клиента.

Полностью нативный Rust-клиент находится в разработке отдельно от опубликованной WASM beta. Его модули авторизации, медиасвязи, чата, файлов и локального хранения проходят локальные испытания. Native beta использует отдельный профиль `zabor-desktop-native-beta`, Windows DPAPI для сессии/ключа и owner/epoch SQLite-хранилище `owners/<owner_id>/chat-YYYY-MM.sqlite3`; история и файловый кэш прошлого месяца удаляются при смене UTC-эпохи в 00:00:00Z 1-го числа, trusted keys сохраняются. Файловый workflow включает подтверждение отправки, копирование исходного файла, получение по запросу, проверку размера/SHA-256, отмену, повтор и сохранение в выбранное место. К файлам применяются раздел 5 и ACCEPTABLE-USE.md; проверка целостности не является модерацией или антивирусной проверкой. Импорт старого профиля ещё не подключён. Наличие исходников и успешная сборка не означают выпуска полноценного клиента или изменения указанных ниже обязательств Сервиса.

Клиентская Rust beta меняет только указанные локальные вычисления DSP; серверы .NET/Go, маршруты и сроки хранения сохраняются. Новые установщики/update channels stable и beta разделены и по умолчанию сохраняют данные. Переход экспериментального клиента в stable выполняется после отдельного подтверждения испытаний владельцем, а не автоматически при выпуске beta.

1. Сервер хранит: имя пользователя, хеш пароля, отображаемое имя, аватар, цвет аватара, текст «о себе», настройки звука, данные достижений, статус присутствия, время последнего входа и настройку его видимости.
2. **Голос, видео и трансляции экрана.** Голосовая связь и трансляции экрана при 1–2 активных зрителях передаются напрямую между участниками по технологии WebRTC (P2P). При прямом соединении участники звонка получают сетевые адреса друг друга — это неотъемлемое свойство P2P-связи. Когда трансляцию экрана смотрят 3 и более активных зрителей (`>= 3`), медиапоток трансляции экрана переключается на селективную пересылку через медиа-узел (SFU) Оператора для разгрузки канала отправителя; при этом пакеты пересылаются в оперативной памяти без декодирования, записи и хранения на сервере.
3. **Сообщения и файлы.** При использовании встроенного обмена сообщениями сервер обрабатывает только метаданные, необходимые для доставки: пару участников, время и порядковые номера сообщений, состояние доставки и прочтения, а также размер и контрольную сумму файлов. **Содержание сообщений и файлов серверу недоступно** — см. раздел 8.
4. **Хранение на устройстве.** История сообщений и файловый кэш Hybrid/native хранятся в `owners/<owner_id>/chat-YYYY-MM.sqlite3` и `chat-files/YYYY-MM/` до 00:00:00Z 1-го числа следующего UTC-месяца либо удаления вручную; trusted keys сохраняются. При открытии чата история сверяется с историей собеседника, а недоставленные сообщения остаются в локальной очереди и отправляются после появления собеседника в сети. Администратор ПК с доступом к профилю, вредоносный процесс или скриншот может увидеть уже отображаемые данные; шифрование не защищает скомпрометированное устройство.
5. **Удаление сообщения в интерфейсе удаляет его на устройстве пользователя.** Копия, уже переданная собеседнику, находится на его устройстве и Оператором не удаляется и не может быть удалена. Команда «очистить чат» удаляет локальную историю и кэш файлов на устройстве пользователя и направляет собеседнику служебный запрос на удаление переданных сообщений; клиент собеседника удаляет свои копии этих сообщений и кэш файлов. Самостоятельно сохранённые пользователями внешние копии файлов не удаляются; Оператор в этом удалении не участвует.
6. **Резервный маршрут, ретрансляция и селективная пересылка.** Если прямое соединение не установлено, зашифрованные пакеты сообщений передаются через сервер Оператора; содержимое при этом остаётся недоступным. Для части соединений применяется ретрансляция трафика (TURN), а для трансляции экрана при 3 и более зрителях — медиа-узел селективной пересылки (SFU); в этих случаях сетевые адреса подключившихся участников технически видит соответствующий узел. Для определения маршрутов используются внешние службы установления соединений (STUN).
7. Оператор не продаёт и не передаёт данные третьим лицам, за исключением случаев, предусмотренных законом.
8. Сервер ведёт технические журналы подключений, включая версию и канал сборки приложения, время подключения и результат проверки подписи, а также технические журналы событий голосовых каналов и трансляций (идентификатор учётной записи и канала, эпоха потока, медиа-узел SFU, результат публикации или подписки, время события; без содержимого медиа). Журналы используются для диагностики и защиты Сервиса.
9. Удаление учётной записи доступно в приложении с подтверждением пользователя, а также по обращению к Оператору.
10. Состав обрабатываемых данных, цели и правовые основания обработки, сроки хранения и порядок реализации прав субъекта определены в [PRIVACY.md](PRIVACY.md), который является неотъемлемой частью Условий.
11. При поддержке восстановления обоими клиентами личный звонок может автоматически возобновляться после кратковременного разрыва серверной сессии в пределах 45 секунд. Завершённый пользователем звонок и обычный выход из аккаунта не запускают новый звонок автоматически. Служебный идентификатор и пара участников хранятся в оперативной памяти, без записи содержимого разговора. Локальные диагностические журналы (включая сводку параметров нативного голосового тракта без PCM и IP-адресов) ограничены ротацией и не отправляются Оператору автоматически.
12. Экспериментальная beta хранит локальные данные отдельно от stable (`zabor-desktop-beta`) и не копирует их автоматически. Очистка и удаление beta не удаляют stable-профиль. Импорт и обратное слияние профилей пока не доступны; раздельные профили не обеспечивают два одновременных входа одного аккаунта на сервере. Срок хранения и правила шифрования не изменяются.

### 8. Шифрование и недоступность содержимого

Порог переключения на SFU относится к активным зрителям трансляции в голосовом канале. При переходе допускается временная передача по обоим маршрутам до подтверждения первого видеокадра; при недоступности SFU используется P2P/TURN. Голос микрофонов (включая неупорядоченный канал данных `zabor-ultra-voice-v2` поверх DTLS/SCTP и опциональный прямой зашифрованный UDP-маршрут `udp-adpcm-2ms` при выключенном `relay_only` в режиме ULL) и поток для удалённого управления остаются на прямом маршруте (или исключительно через TURN при `relay_only`). Обычный выход из учётной записи прекращает связь и незавершённые передачи, но сохраняет локальную историю чата и файлы в пределах правил хранения раздела 7.

1. Обмен сообщениями защищён шифрованием: содержимое недоступно ни Оператору, ни третьим лицам, участвующим в передаче. Закрытые ключи формируются и хранятся **исключительно на устройствах пользователей**; Оператор не формирует, не получает и не хранит закрытые ключи шифрования переписки.
2. Защита устроена по-разному в зависимости от маршрута: при прямом соединении между участниками применяется транспортное шифрование WebRTC, при передаче через сервер Оператора — прикладное шифрование AES-GCM с ключом, выведенным по ECDH. Различие и его последствия описаны в [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md).
3. Оператор **не располагает средствами расшифрования** содержимого сообщений и файлов и не имеет технической возможности их получить. Средства расшифрования в серверной части не реализованы.
4. Применяемые криптографические средства, их назначение и **границы защитных свойств** — включая отсутствие прямой секретности, ограничения модели доверия при первом контакте и различие маршрутов — описаны в [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md), который является неотъемлемой частью Условий.
5. Следствия для пользователя: Оператор не может просмотреть, восстановить, выдать по запросу или удалить содержимое переписки, а также не может отредактировать отдельное сообщение, не затронув учётную запись.
6. Следствие для жалоб: Оператор не может подтвердить или опровергнуть содержание конкретного сообщения по существу. Меры применяются к учётной записи и к доступу к Сервису; порядок изложен в [docs/content-complaints.md](docs/content-complaints.md).

С 24 декабря 2026 года офлайн-доставка использует версию 2 с `X3DH-lite` и `AES-256-GCM` для временных зашифрованных конвертов; ключ выводится через `HKDF-SHA256`, AAD привязан к отправителю, получателю, эпохе, идентификатору конверта и выбранным prekey. Закрытые части использованных одноразовых prekey удаляются после расшифрования, но при их исчерпании применяется fallback на подписанный prekey, поэтому прямая секретность ограничена. Постоянный ключ личности закрепляется по TOFU; смена ключа требует явной пере-привязки через три фигуры/код/SHA-256. Подпись DTLS-отпечатка реализована как функция, но её подключение к WebRTC-сигнализации ещё не завершено, поэтому активный посредник на прямом маршруте остаётся возможным. Оператор не располагает закрытыми ключами и не может расшифровать содержимое; полное описание и ограничения — в [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md).

### 9. Запросы уполномоченных органов

1. Оператор исполняет законные требования уполномоченных государственных органов в пределах законодательства Российской Федерации и в пределах технической возможности, определяемой разделом 8.
2. Оператор может предоставить сведения учётной записи, технические журналы подключений и метаданные обмена сообщениями в объёме, указанном в [docs/legal-requests.md](docs/legal-requests.md).
3. Оператор **не может предоставить** содержимое сообщений и файлов, записи голоса, видео и трансляции экрана, а также закрытые ключи шифрования переписки, поскольку они у него отсутствуют; публичные ключи и prekey перечислены в PRIVACY.md.
4. Оператор не устанавливает на устройства пользователей средства сбора содержимого и не создаёт данные, которыми не располагает.
5. Порядок рассмотрения запросов, проверки их законности и фиксации результатов описан в [docs/legal-requests.md](docs/legal-requests.md).

### 10. Доступность Сервиса

Сервис предоставляется на условиях **«как есть»** и **«как доступно»**. Оператор не гарантирует бесперебойную работу, сохранность данных, определённое качество связи и совместимость с конкретным оборудованием. Возможны технические перерывы, изменение или прекращение работы Сервиса без предварительного уведомления.

### 11. Ограничение ответственности

Сервис предоставляется безвозмездно. В максимально допустимом законом объёме Оператор не несёт ответственности за упущенную выгоду, утрату данных, невозможность использования Сервиса, качество связи и любые косвенные убытки, возникшие в связи с использованием или невозможностью использования Сервиса.

Ничто в настоящем разделе не исключает ответственность, которая не может быть исключена по законодательству Российской Федерации.

### 12. Изменение Условий

Оператор вправе изменять Условия. Действующая редакция публикуется в файле `TERMS.md` репозитория. Существенные изменения раздела 4 объявляются в описании релиза. Продолжение использования Сервиса после публикации новой редакции означает согласие с ней.

### 13. Применимое право

К Условиям применяется право Российской Федерации. Споры, не урегулированные путём переговоров, подлежат рассмотрению по месту жительства Оператора в соответствии с законодательством Российской Федерации.

### 14. Контакты

Обращения по вопросам Сервиса: [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues).
Сообщения об уязвимостях — приватно, через [Security Advisories](https://github.com/vnkdevelop/zabor-desktop/security/advisories/new).

---

## English version

### 1. General

These terms (the **"Terms"**) govern use of the **ZABOR service** — the server infrastructure providing user registration, signaling, voice channels, calls and state synchronization (the **"Service"**).

The Service is provided by an individual, vnkdevelop (the **"Operator"**), free of charge.

#### 1.1. What the Terms do and do not govern

This distinction is fundamental:

- The Terms govern **access to the Service**, i.e. to the Operator's servers.
- The Terms do **not** restrict, and cannot restrict, your rights in the ZABOR software granted by the [GPL-3.0](LICENSE) license. Your rights to use, study, modify and redistribute the code remain fully intact regardless of whether you accept these Terms.

The Operator is under no obligation to provide anyone with access to its servers: GPL-3.0 covers the program, not the Operator's infrastructure. Denying access to the Service is not a restriction of GPL-3.0 rights.

### 2. Acceptance

Using the Service, including creating an account and connecting the application to the server, constitutes acceptance of these Terms. If you do not agree, do not use the Service; you may still run the application against your own server.

The Service may be used by persons aged 14 and over. Persons aged 14 to 18 must have the consent of their legal guardians. Age is not verified by documentary means; the restriction is a condition of use, not a technical measure. Requirements for content transmitted through the Service are set out in [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md), which forms an integral part of these Terms.

### 3. Accounts

1. Registration requires a username and password. You are responsible for keeping your password secure and for all activity under your account.
2. Sharing account access with third parties and creating accounts by automated means are prohibited.
3. The Operator may refuse a username that misleads as to affiliation with the Operator or infringes third-party rights.

### 4. Client application requirements

This is the key section. It does not limit your right to modify the code — it defines which connections the Operator's server accepts.

1. Only **official builds** of the ZABOR application, distributed by the Operator via the [Releases](https://github.com/vnkdevelop/zabor-desktop/releases) page, are admitted to the Service.
2. Official builds transmit a **build signature** on connection. The server verifies it and may reject connections presenting no signature or an invalid one. Technical details are described in [docs/client-attestation.md](docs/client-attestation.md).
3. You must not connect to the Service:
   - self-built, modified or repackaged builds of the application;
   - forks and derivative versions;
   - third-party clients or tools implementing the Service protocol.
4. You must not circumvent, disable, forge or reproduce the build-signature mechanism, nor extract keys from official builds for those purposes.
5. **Forks and derivatives must run their own server backend.** The application source is open and you are free to deploy your own server; connecting a derivative to the Operator's server is not permitted.
6. The Operator may set a minimum supported application version and reject connections from outdated versions where necessary for the Service's operability and security.

Sections 1–4 are conditions of access to the Operator's infrastructure and are not further restrictions within the meaning of GPL-3.0 section 7 as applied to the program.

### 5. Prohibited conduct

When using the Service, you must not:

1. create excessive load, conduct denial-of-service attacks, scan the infrastructure or exploit vulnerabilities;
2. gain unauthorized access to other users' accounts or data;
3. send spam, issue mass automated requests, or use the Service for botnets or automated account farming;
4. post or transmit material whose distribution is prohibited by law, or material infringing third-party rights;
5. engage in harassment, threats, stalking, or deliberate disruption of other users' communications;
6. record other participants' conversations without their consent where such consent is required by law;
7. commercially resell access to the Service without the Operator's consent;
8. impersonate the Operator or official ZABOR support;
9. transmit files or material prohibited by section 2 of [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md);
10. propose for inclusion in the application any material failing section 3 or section 7 of [ACCEPTABLE-USE.md](ACCEPTABLE-USE.md).
11. bypass offline-queue, epoch or envelope-size limits, forge sender/recipient identifiers, or use server keys and envelopes for bulk mailing or any load not required for message delivery.

Responsibility for content transmitted through the Service rests with the user who transmitted it. The Operator performs no pre-moderation of content: messages and files are transmitted encrypted and are not available to the Operator, as set out in section 7.

### 6. Moderation and termination

1. The Operator may restrict, suspend or terminate access to the Service upon breach of these Terms — including breach of section 4 — without prior notice where necessary to protect the Service and its users.
2. The Operator may apply server-side restrictions: server mute, removal from a channel, rate limiting.
3. The Operator is not obliged to justify enforcement decisions or restore access, but will consider appeals via [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues).

### 7. User data

The official ZABOR 4.0.0 build (`com.zabor.desktop`, hybrid Tauri + Rust stack) installs per-machine to `C:\Program Files\ZABOR\ZABOR.exe` and uses a normal account and the existing server API without private activation. When upgrading from Electron 3.7.1 and earlier hybrid test builds, the installer removes previous application binaries while preserving local data (unless the user explicitly unchecks data retention), and on first launch performs a one-shot migration of session, settings, and chat identity from `%APPDATA%\zabor-desktop` (see PRIVACY.md). Setup installs Microsoft WebView2 through its bootstrapper when needed; internet access is required.

As of 24 December 2026, offline delivery causes the server to process public messaging keys, public one-time prekeys and temporary encrypted `OfflineChatEnvelopes`; their scope and retention are set out in sections 3.3, 4, 6 and 9 of [PRIVACY.md](PRIVACY.md). An envelope is removed after recipient acknowledgement and on a UTC epoch change; until acknowledgement the server sees metadata but neither plaintext nor file bytes. On the device, history and the file cache are organised by UTC epoch in `chat-YYYY-MM.sqlite3` and `chat-files/YYYY-MM/`; incoming images up to 8 MiB may be automatically cached in `chat-files/YYYY-MM/` for inline preview (without writing to an external folder until explicit user action), and images pasted via Ctrl+V (up to 16 MiB) are sent as ordinary files. On moving to a new epoch the previous local files are deleted while `trusted-keys.sqlite3` survives. The user still cannot expect the Operator to restore deleted content or revoke data already copied by a peer.

The official 4.0.0 installer uses the fixed `%ProgramFiles%\ZABOR` (`C:\Program Files\ZABOR`) folder, identifier `com.zabor.desktop`, and elevated auto-updates via `ZABOR-Setup-<version>-x64.exe` and `zabor-hybrid-manifest.json`. Setup accepts Electron 3.7.1 silent auto-update flags (`/S --updated --keep-app-data --force-run`). Profile data is described separately in [PRIVACY.md](PRIVACY.md). File transfers between Hybrid and Electron require Electron to support receive receipts on the WebRTC file channel.

Hybrid-development clarification of 17 November: the account/persistent fixture connects
original React actions to the original Rust account/preferences/voice-control/chat/file/
achievement modules only in its own synthetic test environment. The separate
hybrid-private namespace, native DPAPI/SQLite, resume and durable Logout are described
in PRIVACY.md section 6. Normal window closing preserves sign-in data in the persistent
profile. Explicit sign-out removes the saved session and retains history/trusted keys/external saved files;
in-flight writes are awaited through exact completion rather than reported as early
cancellation results. These mechanisms change neither sections 5/7/8 commitments,
section 4 Service admission nor cryptographic limitations. A prototype/debug EXE,
partially connected UI and successful scoped tests are neither a finished private NSIS
nor a stable 3.7.1 upgrade. File-queue overflow, cleanup and full live/physical/isolated
conditions still require completion; failed checks are not rewritten as successes.
The historical descriptions below refer to their dated stages.

Explicit receiver-probe of 14 November displays an owned synthetic fixture through
original native RTC/VideoReceiver and local binary IPC in the React cards. Normal
startup is unchanged; account login, physical devices and working data are disconnected.
Only the explicit UI harness temporarily creates synthetic screenshots and removes
them after testing. This developer mode and aggregate capture timing establish no
full-client acceptance and change no Service admission, rights, retention or release terms.

Explicit device-probe of 14 November admits bounded local camera/microphone checks
only following separate user consent, without servers, media submission, recordings
or working profiles. This developer tool does not activate devices at normal startup
and changes neither Service admission, user rights nor data-retention obligations.
Local checks are not a client release or full call/calibration acceptance.

Separate media-bench testing of 13 November 2026 captures a synthetic fixture window
through original native WebRTC/VideoReceiver on one machine, without account-server
login, camera, microphone or working profiles. Pixels stay in memory; local reports
contain bounded diagnostic metrics only. A release build of this headless tool is not
a client release and changes neither server admission in section 4 nor obligations
in sections 5, 7 and 8. Loopback capture/receiver tests do not establish acceptance of
real calls, devices, data, UI or installers.

Native-development addendum of 9 November 2026: a separate copy-import/recovery/rollback CLI requires explicit consent for the exact action, independent account login and source-key/runtime/helper/whole-bundle approval; it does not change server admission restrictions in section 4. Server connection and its presence/primary-connection effects need separate authorization; successful export is not owner proof. The original profile is preserved, and rollback only quarantines the complete native beta without reverse merging or deletion. This locally synthetically checked code does not constitute published import, real-Chromium compatibility or full-client acceptance; see [commands and prerequisites](docs/migration/native-import-command.md).

Native audio/DSP adapters and the bounded mixer are connected to voice sessions in the client under development and undergo local testing; physical acceptance, hotplug and complete compatibility remain unfinished. They do not moderate content, add voice recording on the server or disk, or change user rights, age restrictions or the product licence. Their presence does not constitute native beta readiness or publication.

WASAPI route switching/recovery is implemented in code, retaining DSP/RTC tracks, using system-default fallback without changing the selected ID, and limiting retries. This synthetically tested mechanism does not constitute physical hotplug/AEC acceptance or readiness of the settings/microphone-test interface.

Native audio preferences, per-user volume and session-bound saving have been added to the client under development but still require complete interface and compatibility checks. Relay-only applies to new RTC connections; existing connections require a restart for complete application. This setting is not a promise of anonymity and does not change data-processing terms, user rights or release readiness.

The local microphone test is being developed separately from complete client readiness: audio stays in one five-second memory buffer, and local monitoring does not revoke network mute/deafen restrictions. Shared-runtime and functional Slint-panel wiring are implemented and checked locally; exact visual/motion, processor-health, physical and complete acceptance remain unfinished. A core/runtime/panel implementation and local checks do not constitute a published client or changes to user rights.

The fully native Rust client is being developed separately from the published WASM beta. Its authentication, media, chat, file and persistence modules undergo local testing. Native beta uses a separate `zabor-desktop-native-beta` profile, current-user Windows DPAPI for sessions/keys and owner/epoch SQLite storage `owners/<owner_id>/chat-YYYY-MM.sqlite3`; history and file cache of the previous month are deleted at the UTC epoch change at 00:00:00Z on the 1st, while trusted keys survive. File handling includes send confirmation, source copying, requested downloads, size/SHA-256 verification, cancellation, retry and saving to a chosen location. Section 5 and ACCEPTABLE-USE.md apply to files; integrity checking is neither moderation nor antivirus scanning. Legacy-profile import is not connected yet. Available source and a successful build do not constitute a full client release or change the Service commitments below.

The client Rust beta changes only the stated local DSP calculations; .NET/Go servers, routes and retention remain unchanged. New stable/beta installers and update channels are separate and preserve data by default. Promotion of the experimental client to stable requires separate owner test approval and does not occur automatically when a beta is released.

1. The server stores: username, password hash, display name, avatar, avatar colour, "about me" text, audio settings, achievement data, presence status, last-seen time and its visibility setting.
2. **Voice, video and screen shares.** Voice calls and screen shares watched by 1–2 active viewers are transmitted directly between participants over WebRTC (P2P). In a direct connection, call participants learn each other's network addresses — this is inherent to P2P communication. When a screen share is watched by 3 or more active viewers (`>= 3`), the screen-share media stream switches to selective forwarding through the Operator's media node (SFU) to offload the sender's upstream; packets are forwarded in volatile memory without decoding, recording, or storage on the server.
3. **Messages and files.** When the built-in messaging feature is used, the server processes only the metadata required for delivery: the pair of participants, send time and message sequence numbers, delivery and read state, and the size and checksum of files. **The content of messages and files is not available to the server** — see section 8.
4. **On-device storage.** Hybrid/native message history and file cache are stored in `owners/<owner_id>/chat-YYYY-MM.sqlite3` and `chat-files/YYYY-MM/` until 00:00:00Z on the 1st of the next UTC month or manual deletion; trusted keys survive. Opening a chat reconciles history with the other participant, and undelivered messages remain queued locally until the recipient comes online. A PC administrator with access to the profile, a malicious process or a screenshot can see data already displayed; encryption does not protect a compromised device.
5. **Deleting a message in the interface deletes it on the user's device.** A copy already delivered to the other participant resides on their device and is not, and cannot be, deleted by the Operator. The “clear chat” action deletes the local history and file cache on the user's device and sends the other participant a service request to delete delivered messages; the other participant's client removes its copies of those messages and cached files. External file copies independently saved by users are not deleted; the Operator does not participate in this deletion.
6. **Fallback route, relaying and selective forwarding.** Where a direct connection is not established, encrypted message packets are transmitted through the Operator's server; their content remains unavailable. Some connections use traffic relaying (TURN), and screen shares with 3 or more viewers use a Selective Forwarding Unit (SFU) media node; in those cases the network addresses of connected participants are technically visible to the respective node. External connection-establishment services (STUN) are used to determine routes.
7. The Operator does not sell or transfer data to third parties except as required by law.
8. The server keeps technical connection logs, including application version and build channel, connection time and signature verification result, as well as technical logs of voice-channel and stream events (account and channel identifiers, stream epoch, SFU media node, publish or subscribe result, event time; without media content). Logs are used for diagnostics and to protect the Service.
9. Account deletion is available in the application with user confirmation and on request to the Operator.
10. The categories of data processed, the purposes and legal bases of processing, retention periods and the procedure for exercising data subject rights are set out in [PRIVACY.md](PRIVACY.md), which forms an integral part of these Terms.
11. If both clients support recovery, a direct call may automatically resume within 45 seconds after a brief server-session interruption. Explicit termination or normal sign-out does not initiate a new call automatically. The control identifier and participant pair remain in memory without recording conversation contents. Local diagnostic logs (including sanitized native voice-pipeline metrics without PCM or IP addresses) are rotated and are not sent to the Operator automatically.
12. Experimental beta stores local data separately from stable (`zabor-desktop-beta`) and does not copy it automatically. Clearing and uninstalling beta do not delete the stable profile. Profile import and reverse merging are not yet available; separate profiles do not provide two simultaneous server logins for one account. Retention and encryption rules are unchanged.

### 8. Encryption and unavailability of content

The SFU threshold counts active viewers of a share in a voice channel. During a transition, both routes may remain active until reception of a first video frame is confirmed; P2P/TURN is used if SFU is unavailable. Microphone audio (including the unordered `zabor-ultra-voice-v2` DTLS/SCTP data channel and the optional direct encrypted UDP route `udp-adpcm-2ms` when `relay_only` is disabled in ULL mode) and the remote-control stream retain the direct route (or TURN exclusively under `relay_only`). Normal sign-out terminates communication and unfinished transfers but retains local chat history and files under the retention rules in section 7.

1. Messaging is protected by encryption: the content is unavailable both to the Operator and to third parties involved in transmission. Private keys are generated and stored **exclusively on users' devices**; the Operator does not generate, receive or store private messaging encryption keys.
2. Protection differs by route: on a direct connection between participants, WebRTC transport encryption applies; when traffic passes through the Operator's server, application-layer AES-GCM encryption with an ECDH-derived key applies. The difference and its consequences are described in [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md).
3. The Operator has **no means of decrypting** message or file content and no technical means of obtaining it. No decryption facilities exist on the server side.
4. The cryptographic facilities used, their purpose and the **limits of their protective properties** — including the absence of forward secrecy, the limitations of the trust-on-first-use model and the difference between routes — are described in [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md), which forms an integral part of these Terms.
5. Consequences for the user: the Operator cannot view, restore, disclose on request or delete the content of conversations, and cannot edit an individual message without affecting the account.
6. Consequence for complaints: the Operator cannot confirm or refute the substance of a particular message. Measures apply to the account and to access to the Service; the procedure is set out in [docs/content-complaints.md](docs/content-complaints.md).

As of 24 December 2026, offline delivery uses version 2 with `X3DH-lite` and `AES-256-GCM` for temporary encrypted envelopes; the key is derived via `HKDF-SHA256`, and AAD binds sender, recipient, epoch, envelope identifier and selected prekeys. Private parts of consumed one-time prekeys are deleted after decryption, but a `SignedPreKey` fallback applies once they are exhausted, so forward secrecy is limited. The long-term identity key is pinned under TOFU; a key change requires explicit re-pinning through three figures/code/SHA-256. DTLS-fingerprint signing is implemented as a function but is not yet wired into WebRTC signalling, so an active intermediary on the direct route remains possible. The Operator holds no private keys and cannot decrypt content; the full description and limitations are in [CRYPTO-NOTICE.md](CRYPTO-NOTICE.md).

### 9. Requests from competent authorities

1. The Operator complies with lawful requests from competent state authorities within the law of the Russian Federation and within the technical capability defined by section 8.
2. The Operator may provide account details, technical connection logs and message metadata in the scope set out in [docs/legal-requests.md](docs/legal-requests.md).
3. The Operator **cannot provide** the content of messages and files, recordings of voice, video or screen shares, or private messaging encryption keys, because it does not hold them; public keys and prekeys are listed in PRIVACY.md.
4. The Operator does not install content-collection tools on users' devices and does not create data it does not hold.
5. The procedure for reviewing requests, verifying their lawfulness and recording outcomes is described in [docs/legal-requests.md](docs/legal-requests.md).

### 10. Availability

The Service is provided **"as is"** and **"as available"**. The Operator does not warrant uninterrupted operation, data retention, any particular call quality, or compatibility with specific hardware. Maintenance interruptions, changes or discontinuation of the Service may occur without prior notice.

### 11. Limitation of liability

The Service is provided free of charge. To the maximum extent permitted by law, the Operator is not liable for lost profits, data loss, inability to use the Service, call quality, or any indirect damages arising from use of or inability to use the Service.

Nothing in this section excludes liability that cannot be excluded under the legislation of the Russian Federation.

### 12. Changes to the Terms

The Operator may amend these Terms. The current version is published in the repository's `TERMS.md`. Material changes to section 4 will be announced in the release notes. Continued use of the Service after publication constitutes acceptance.

### 13. Governing law

These Terms are governed by the law of the Russian Federation. Disputes not resolved through negotiation shall be heard at the Operator's place of residence in accordance with the legislation of the Russian Federation.

### 14. Contact

Service enquiries: [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues).
Vulnerability reports: privately, via [Security Advisories](https://github.com/vnkdevelop/zabor-desktop/security/advisories/new).

---

Copyright © 2026 vnkdevelop.
