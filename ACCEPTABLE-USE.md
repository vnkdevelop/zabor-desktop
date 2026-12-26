# Правила допустимого использования ZABOR / ZABOR Acceptable Use Policy

> Редакция от 30 ноября 2026 года. Предыдущая редакция — от 7 ноября 2026 года.
> Русская версия является основной и имеет преимущественную силу при расхождении с переводом.
> The Russian version is authoritative; the English translation follows below.

Настоящие Правила раскрывают раздел 5 [TERMS.md](TERMS.md) применительно к содержимому, которое пользователи передают друг другу через Сервис, и к материалам, которые пользователи предлагают для включения в приложение. Правила не ограничивают права на программный код по лицензии [GPL-3.0](LICENSE).

---

## Русская версия

### 1. Область применения

Правила применяются к:

1. текстовым сообщениям, передаваемым через встроенный обмен сообщениями;
2. файлам, передаваемым между пользователями;
3. голосовому общению, видео и трансляции экрана;
4. изображениям и текстам профиля: аватару, отображаемому имени, тексту «о себе»;
5. материалам, предлагаемым пользователями для включения в приложение, включая шутки для раздела «шутейка».

### 2. Запрещённое содержимое

Запрещается передавать, размещать и предлагать материалы:

1. распространение которых запрещено законодательством Российской Федерации;
2. содержащие материалы сексуального характера с участием несовершеннолетних и любые материалы, связанные с сексуализацией, совращением или эксплуатацией несовершеннолетних;
3. призывающие к насилию, вражде или ненависти по признаку пола, расы, национальности, языка, происхождения, отношения к религии, убеждений, принадлежности к социальной группе;
4. содержащие угрозы, травлю, преследование, целенаправленную травлю отдельных лиц;
5. разглашающие персональные данные третьих лиц без их согласия, включая адреса, телефоны, документы, интимные изображения;
6. содержащие вредоносный код, ссылки на фишинговые и вредоносные ресурсы;
7. нарушающие авторские права, права на товарные знаки и иные права третьих лиц;
8. рекламные и спам-материалы, массовые рассылки без согласия получателей;
9. материалы, выдающие себя за материалы Оператора или официальной поддержки ZABOR.

### 3. Дополнительные требования к материалам, предлагаемым для включения в приложение

Материалы, предлагаемые для включения в приложение (в том числе шутки), должны:

1. не подпадать под раздел 2;
2. не содержать оскорблений и уничижительных высказываний в адрес отдельных лиц и групп;
3. не содержать персональных данных третьих лиц;
4. быть оригинальными либо допускать свободное использование;
5. быть пригодными для показа в приложении, предназначенном для лиц от 14 лет.

Оператор **вправе отклонить или удалить** любой предложенный материал без объяснения причин. Предложение материала не создаёт обязанности его использовать.

### 4. Передача файлов

Этот раздел распространяется также на разрабатываемый нативный Rust-клиент. Его локальная проверка размера и SHA-256 подтверждает целостность передачи, но не проверяет допустимость или безопасность содержимого. В Hybrid отправитель подтверждает выбор в системном диалоге или в чате после перетаскивания; получение требует действия получателя. Показ сохранённого файла в проводнике не означает автоматического исполнения файла. Действующие возрастные ограничения и ответственность за содержимое сохраняются.

1. Размер одного файла не ограничивается Оператором; он ограничен только свободным местом на устройствах отправителя и получателя, поскольку файлы хранятся локально у участников.
2. Ответственность за содержимое переданного файла несёт пользователь, его отправивший.
3. **Оператор не проверяет содержимое файлов**, поскольку они передаются напрямую между участниками и Оператору недоступны. Это означает, что Оператор не осуществляет предварительную модерацию файлов и не может гарантировать их безопасность.
4. Получателю рекомендуется проверять получаемые файлы средствами защиты операционной системы.

### 5. Голосовое общение и запись

Нативные фильтры, gate, локальные модели шумоподавления и VAD не проверяют допустимость речи и не заменяют модерацию. Эти модули находятся на этапе локальных испытаний; их добавление не изменяет действующие ограничения на общение, запись и возраст пользователей.

1. Запрещается умышленно создавать помехи связи, заглушать участников, использовать звуковые средства для срыва общения.
2. Запись разговора допускается только при наличии согласия всех записываемых участников, когда такое согласие требуется законом. Ответственность за соблюдение этого требования несёт записывающий.
3. Оператор не ведёт запись голосовых каналов и звонков.

### 6. Несовершеннолетние

1. Сервис не предназначен для лиц младше 14 лет.
2. Лица от 14 до 18 лет используют Сервис с согласия законных представителей.
3. Запрещается использовать Сервис для установления контакта с несовершеннолетними в целях сексуальной эксплуатации, склонения к противоправным действиям, вовлечения в опасные занятия и в любых иных противоправных целях.
4. О выявлении таких случаев следует незамедлительно сообщить Оператору через [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues) с пометкой `safety`. Такие обращения рассматриваются в приоритетном порядке.

### 7. Ограничения по возрасту содержимого

Приложение предназначено для аудитории от 14 лет. Материалы, предлагаемые для включения в приложение, должны соответствовать этому ограничению. Материалы, содержащие описания жестокости, смерти, увечий, сексуальные сцены и оскорбительные высказывания, для включения в приложение не принимаются.

### 8. Последствия нарушения

1. Оператор вправе ограничить, приостановить или прекратить доступ к Сервису при нарушении настоящих Правил в порядке раздела 6 [TERMS.md](TERMS.md).
2. Оператор вправе применять серверные ограничения: отключение микрофона, исключение из канала, ограничение частоты запросов, блокирование учётной записи.
3. Оператор вправе удалить предложенный материал из приложения и из репозитория.

### 9. Ограничение возможностей Оператора

Оператор прямо указывает: в связи с архитектурой Сервиса содержимое сообщений, файлов, голоса и видео **Оператору недоступно** (см. раздел 4 [PRIVACY.md](PRIVACY.md)). Оператор не осуществляет предварительную модерацию и не проверяет содержимое в режиме реального времени. Меры применяются на основании обращений пользователей, требований уполномоченных органов и общедоступных сведений.

Порядок направления жалоб на содержимое описан в [docs/content-complaints.md](docs/content-complaints.md).

---

## English version

### 1. Scope

This Policy applies to:

1. text messages transmitted through the built-in messaging feature;
2. files transferred between users;
3. voice communication, video and screen shares;
4. profile images and text: avatar, display name, "about me" text;
5. material users propose for inclusion in the application, including jokes for the "joke of the day" section.

### 2. Prohibited content

You must not transmit, post or propose material:

1. whose distribution is prohibited by the law of the Russian Federation;
2. constituting sexual content involving minors, or any material relating to the sexualization, grooming or exploitation of minors;
3. advocating violence, hostility or hatred on grounds of sex, race, nationality, language, origin, religion, beliefs or membership of a social group;
4. containing threats, bullying, stalking or targeted harassment of individuals;
5. disclosing third parties' personal data without their consent, including addresses, phone numbers, documents, intimate images;
6. containing malicious code or links to phishing and malicious resources;
7. infringing copyright, trademark or other third-party rights;
8. advertising and spam material, or mass unsolicited messaging;
9. material impersonating the Controller or official ZABOR support.

### 3. Additional requirements for material proposed for inclusion in the application

Material proposed for inclusion in the application (including jokes) must:

1. fall outside section 2;
2. contain no insults or derogatory statements about individuals or groups;
3. contain no third parties' personal data;
4. be original or permit free use;
5. be suitable for display in an application intended for persons aged 14 and over.

The Controller **may reject or remove** any proposed material without stating reasons. Proposing material creates no obligation to use it.

### 4. File transfer

This section also applies to the native Rust client under development. Its local size/SHA-256 check verifies transfer integrity, not content permissibility or safety. In Hybrid, the sender confirms the selection in the system picker or in the chat after dropping files; downloading requires recipient action. Revealing a saved file in Explorer does not automatically execute it. Existing age restrictions and responsibility for content continue to apply.

1. The Controller sets no size limit for a single file; it is bounded only by the free space on the sender's and recipient's devices, since files are stored locally with the participants.
2. Responsibility for the content of a transferred file rests with the user who sent it.
3. **The Controller does not inspect file contents**, because files are transferred directly between participants and are not available to the Controller. Accordingly, the Controller performs no pre-moderation of files and cannot guarantee their safety.
4. Recipients are advised to scan received files with their operating system's security tools.

### 5. Voice communication and recording

Native filters, gates, local noise-suppression and VAD models do not assess speech permissibility or replace moderation. These modules are undergoing local testing; adding them does not change the existing restrictions on communication, recording or user age.

1. You must not deliberately disrupt communication, mute participants, or use audio means to break up conversations.
2. Recording a conversation is permitted only with the consent of all recorded participants where such consent is required by law. Responsibility for compliance rests with the person recording.
3. The Controller does not record voice channels or calls.

### 6. Minors

1. The Service is not intended for persons under 14.
2. Persons aged 14 to 18 use the Service with the consent of their legal guardians.
3. You must not use the Service to contact minors for the purposes of sexual exploitation, inducement to unlawful acts, involvement in dangerous activities, or any other unlawful purpose.
4. Any such case should be reported immediately to the Controller via [GitHub Issues](https://github.com/vnkdevelop/zabor-desktop/issues) labelled `safety`. Such reports are handled on a priority basis.

### 7. Content age restrictions

The application is intended for an audience aged 14 and over. Material proposed for inclusion must be consistent with that restriction. Material containing depictions of cruelty, death, injury, sexual scenes or derogatory statements is not accepted for inclusion.

### 8. Consequences of violation

1. The Controller may restrict, suspend or terminate access to the Service for breach of this Policy, in accordance with section 6 of [TERMS.md](TERMS.md).
2. The Controller may apply server-side restrictions: server mute, removal from a channel, rate limiting, account blocking.
3. The Controller may remove proposed material from the application and from the repository.

### 9. Limits of the Controller's capability

The Controller states expressly: given the architecture of the Service, the content of messages, files, voice and video is **not available to the Controller** (see section 4 of [PRIVACY.md](PRIVACY.md)). The Controller performs no pre-moderation and does not inspect content in real time. Measures are applied on the basis of user reports, requests from competent authorities, and publicly available information.

The procedure for content complaints is described in [docs/content-complaints.md](docs/content-complaints.md).

---

Copyright © 2026 vnkdevelop.
