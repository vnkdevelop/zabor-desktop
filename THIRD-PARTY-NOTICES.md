# Third-party notices

Updated: 2026-12-26.

ZABOR Desktop is distributed under GPL-3.0-only. It redistributes the third-party
components listed below. Their own licence terms apply to them.

## React/Rust shell prototype

Ordinary ZABOR Hybrid test packaging uses the same original React/Rust dependencies,
ONNX Runtime DLLs and WebView2Loader, together with their collected licence texts. The
unmodified Visual C++ Runtime 14.51.36247.0 DLLs are packaged app-locally from Visual
Studio's redistributable directory, with Microsoft's redistribution notice and separate
licence terms; no system-wide Visual C++ installation is required. It
adds Microsoft's SHA-256-pinned WebView2 bootstrapper for automatic Runtime installation
when missing; the bootstrapper is Microsoft-signed, not a signature of ZABOR. Its downloads
contact Microsoft. No new analytics or chat/media recipient is introduced. This is a
separate test product identity, not a completed stable/Beta cutover or public release.

Обычная тестовая ZABOR Hybrid использует прежние React/Rust-зависимости, DLL ONNX Runtime
и WebView2Loader с собранными текстами лицензий. Неизменённые DLL Visual C++ Runtime
14.51.36247.0 поставляются рядом с EXE из redistributable-каталога Visual Studio с
уведомлением Microsoft и отдельными условиями лицензии; установка в систему не требуется.
Добавлен закреплённый по SHA-256
bootstrapper WebView2 для автоматической установки отсутствующего Runtime. Подпись
Microsoft относится только к bootstrapper, не к ZABOR; загрузка обращается к Microsoft.
Новые аналитические службы или получатели chat/media данных не добавлены. Это отдельная
тестовая identity, не завершённый переход stable/Beta и не публичный релиз.

The 17 November account/persistent/voice/chat/file/achievement integration reuses the
existing first-party Application and locked native dependencies. Tracked append/flush,
native grants, weak resource reservations and the bounded event inbox introduce no
additional external service or third-party dependency. Original React presentation is
retained; legacy browser networking/storage/media cores are excluded by the hybrid
build adapter. The explicit test EXE remains an unaccepted development artifact, not
a redistributed WebView2 runtime, complete production dependency inventory or NSIS.
The historical prototype entries below describe their respective stages.

Интеграция account/persistent/voice/chat/files/achievements от 17 ноября переиспользует
собственный Application и прежние закреплённые native зависимости. Tracked append/flush,
native grants, weak resource reservations и ограниченная очередь не добавляют внешних
служб или сторонних зависимостей. Исходное React-представление сохраняется; старые
browser networking/storage/media ядра исключены build-adapter гибрида. Явный тестовый
EXE остаётся непринятым development-артефактом, не поставкой WebView2 runtime, полным
production inventory или NSIS. Исторические записи ниже относятся к своим этапам.

### Дополнение лицензий private-гибрида / Private hybrid licence supplement

`licenses/hybrid/supplements.json` сохраняет отсутствовавший в опубликованных crates
MIT-текст для `webview2-com` 0.39.1, `webview2-com-sys` 0.39.1 и
`webview2-com-macros` 0.8.1 (Copyright (c) 2021 Bill Avery). Два файла получены
с точных опубликованных ревизий `wravery/webview2-rs`; их исходный Git blob,
размер, SHA-256 и Cargo.lock checksums закреплены в supplement. Offline-проверка
`scripts/hybrid/private-license-check.py --cargo-cache <registry-cache>` сверяет
тексты и VCS/лицензионные метаданные с checksummed архивами crates. Это частичное
закрытие текстов лицензий, не юридическое одобрение, полный dependency payload,
приёмка клиента или поставка Microsoft WebView2 Runtime. Состав зависимостей,
лицензия GPL-3.0-only и права на Знаки не изменены.

`licenses/hybrid/supplements.json` preserves the MIT text absent from the published
`webview2-com` 0.39.1, `webview2-com-sys` 0.39.1 and `webview2-com-macros` 0.8.1
crates (Copyright (c) 2021 Bill Avery). The two files come from their exact published
`wravery/webview2-rs` revisions; their original Git blob, size, SHA-256 and Cargo.lock
checksums are pinned in the supplement. The offline
`scripts/hybrid/private-license-check.py --cargo-cache <registry-cache>` check verifies
the texts and VCS/licence metadata against checksummed crate archives. This is partial
licence-text closure, not legal approval, a complete dependency payload, client
acceptance or redistribution of Microsoft WebView2 Runtime. Dependency composition,
the GPL-3.0-only product licence and rights to the Marks are unchanged.

Supplement также сохраняет дословный официальный MPL 2.0 для `selectors` 0.38.0.
Связь с пакетом подтверждается MPL-уведомлением в `lib.rs` checksummed crate
ревизии `572ecba2d1600e7c3d490586692a209faf703baa`, а не текстом из соседней
ревизии репозитория. Текст Mozilla закреплён по размеру и SHA-256; source notice,
VCS и license metadata проверяются offline.

The supplement also preserves the verbatim official MPL 2.0 for `selectors` 0.38.0.
Its package association is verified through the MPL notice in `lib.rs` from the
checksummed crate at revision `572ecba2d1600e7c3d490586692a209faf703baa`, not a
licence from a neighbouring repository revision. Mozilla's text is size/SHA-256
pinned; the source notice, VCS and licence metadata are checked offline.

`licenses/hybrid/npm-supplements.json` сохраняет MIT-текст Microsoft для
`onnxruntime-common` 1.27.0 и `onnxruntime-web` 1.27.0. Точная ревизия
`8f0278c77bf44b0cc83c098c6c722b92a36ac4b5` связана с checksummed npm-архивами
через дословные source notices в `lib/env.ts` и `lib/index.ts`, их Git blobs и
встроенный WASM `git-commit-id=8f0278c77b`. LICENSE получен из публичной копии
репозитория `raymondxyang/onnxruntime`, не с недоступного исходного endpoint.
Размер, SHA-256 и Git blob текста закреплены; offline-проверка
`scripts/hybrid/private-npm-license-check.py --npm-cache <npm-cache/_cacache>`
сверяет package-lock SHA-512, архивные metadata, source notices и WASM-ревизию
без распаковки. Лицензия native ONNX 1.31.1 не подставлена. Для `guid-typescript`
1.0.9 (в опубликованном npm-архиве файл `LICENSE` отсутствует;
непринятый PR #30 не использован) в supplement закреплены дословный `package.json`
из checksummed архива (`"license": "ISC"`, `"author": "nicolas"`) и дословный текст
SPDX `ISC.txt` (`v3.25.0`). Для `WebView2Loader.dll` 1.0.3800.47 (Microsoft
Corporation, поставляемой через `webview2-com-sys` 0.39.1) закреплён дословный
`LICENSE.txt` (BSD-3-Clause) из пакета NuGet `Microsoft.Web.WebView2` 1.0.3800.47,
чей `runtimes/win-x64/native/WebView2Loader.dll` совпадает побайтно. Это не
юридическое одобрение, а закрытие текстов и provenance для сборки private-гибрида;
лицензия GPL-3.0-only, исключение переупаковки Microsoft WebView2 Runtime и права на
Знаки остаются без изменений.

`licenses/hybrid/npm-supplements.json` preserves Microsoft's MIT text for
`onnxruntime-common` 1.27.0 and `onnxruntime-web` 1.27.0. Exact revision
`8f0278c77bf44b0cc83c098c6c722b92a36ac4b5` is associated with the checksummed
npm archives through verbatim source notices in `lib/env.ts` and `lib/index.ts`,
their Git blobs and the embedded WASM `git-commit-id=8f0278c77b`. The LICENSE
comes from the public `raymondxyang/onnxruntime` repository copy, not the
unavailable original endpoint. Its size, SHA-256 and Git blob are pinned; the
offline `scripts/hybrid/private-npm-license-check.py --npm-cache <npm-cache/_cacache>`
check verifies package-lock SHA-512, archive metadata, source notices and WASM
revision without extraction. The native ONNX 1.31.1 licence is not substituted.
For `guid-typescript` 1.0.9 (the published npm tarball has no upstream `LICENSE` file;
unmerged PR #30 is not used), the supplement pins the verbatim `package.json` from the
checksummed archive (`"license": "ISC"`, `"author": "nicolas"`) paired with verbatim
SPDX `ISC.txt` (`v3.25.0`). For `WebView2Loader.dll` 1.0.3800.47 (Microsoft
Corporation, shipped via `webview2-com-sys` 0.39.1), the verbatim `LICENSE.txt`
(BSD-3-Clause) is pinned from the `Microsoft.Web.WebView2` 1.0.3800.47 NuGet package
whose `runtimes/win-x64/native/WebView2Loader.dll` matches byte-for-byte. This is
licence-text and provenance closure for the private hybrid bundle, not legal
approval; the GPL-3.0-only product licence, non-redistribution of Microsoft WebView2
Runtime and rights to the Marks remain unchanged.

The explicit debug-only `src-tauri` prototype adds Tauri 2.12.5 and
tauri-build 2.7.4 (MIT OR Apache-2.0, Tauri Contributors,
<https://github.com/tauri-apps/tauri>). It uses the system Microsoft WebView2
Runtime on Windows and reuses the original React/CSS/Anime.js source. WebView2
is not redistributed by this unbundled prototype. Exact Rust dependencies are
recorded in `rust/Cargo.lock`; Slint and slint-build are excluded from the
prototype's normal/build dependency tree. Slint is selected only by the optional
native-ui configuration or native regression dev-dependencies. This is not the
production dependency tree and does not constitute a client migration or release.
WebView2 lifecycle, outbound traffic, clean-machine provisioning and the complete
transitive licence bundle require separate acceptance before distribution.
The optional static visual comparator uses the already installed Electron development
dependency as an isolated fixture reference; it adds no new npm/runtime dependency and
does not redistribute that reference or alter the production bundle.
The optional feature-gated native media benchmark reuses existing libwebrtc/ScreenCapture/
VideoReceiver, Tokio, serde_json and the installed Electron dev fixture. Its local
Windows diagnostics use Python standard-library ctypes only. No new external service
or redistributed runtime is added; its optimized release build is not a client release.
The separately admitted device-probe reuses existing CameraCapture/zabor-camera,
WASAPI DeviceStream, MicProcessor and cleanup tracking. Its optional futures-util and
tokio-util dependencies already occur in the locked native dependency tree; no new
device driver, recorder or externally hosted service is introduced.
The opt-in receiver-probe UI reuses the same existing native RTC/VideoReceiver pair
and binary Tauri IPC, with tokio-util cancellation and original cleanup ownership.
Opt-in capture timings use Rust standard-library counters only. No dependency/runtime,
device driver or hosted service is added by these variants.

Явный debug-прототип `src-tauri` добавляет Tauri 2.12.5 и tauri-build 2.7.4
(MIT OR Apache-2.0, Tauri Contributors) и использует системный Microsoft WebView2
Runtime на Windows, исходные React/CSS/Anime.js. WebView2 этим прототипом без
упаковки не распространяется. Rust-зависимости закреплены в `rust/Cargo.lock`;
Slint и slint-build исключены из normal/build dependency tree прототипа.
Slint включается только опциональной native-ui конфигурацией или dev-dependencies
нативных regression tests. Это не production dependency tree, завершённая миграция или релиз.
Жизненный цикл и сетевые обращения WebView2, установка на чистую машину и полный
комплект транзитивных лицензий требуют отдельной приёмки до распространения.
Явный статический visual comparator использует уже установленный Electron dev dependency
как изолированный fixture reference; новых npm/runtime-зависимостей не добавляет, reference
не распространяет и production bundle не меняет.
Явный feature-gated native media benchmark переиспользует libwebrtc/ScreenCapture/
VideoReceiver, Tokio, serde_json и установленный Electron dev fixture. Локальная Windows
диагностика использует только ctypes стандартной библиотеки Python. Новых внешних служб
или распространяемых runtime нет; оптимизированная release-сборка стенда не является
релизом клиента.
Отдельно допускаемый device-probe переиспользует CameraCapture/zabor-camera, WASAPI
DeviceStream, MicProcessor и cleanup tracker. Его опциональные futures-util и tokio-util
уже присутствуют в закреплённом native dependency tree; новых драйверов, recorder или
внешних размещённых служб нет.
Явный receiver-probe UI переиспользует ту же исходную native RTC/VideoReceiver пару и
бинарный Tauri IPC, отмену tokio-util и исходное владение cleanup. Опциональные capture
timings используют только счётчики стандартной библиотеки Rust. Новых зависимостей/runtime,
драйверов или внешних размещённых служб эти варианты не добавляют.

## Native Rust UI development preview

The `rust/crates/zabor-native` development preview uses Slint 1.18.1 and
slint-build 1.18.1, Copyright © Slint Developers, <https://github.com/slint-ui/slint>.
ZABOR uses their GPL-3.0-only licensing option. The preview uses the winit window
backend, femtovg renderer and AccessKit accessibility support. Exact dependency
versions and checksums are pinned in `rust/Cargo.lock`; this preview is not part
of the published Electron beta installers.

The optional first-party `rust/crates/zabor-native-ui` crate now owns Slint code
generation from the unchanged `zabor-native/ui/root.slint` sources. Native
configuration retains it; the hybrid does not select it. This changes build ownership,
not the Slint version, licensing option or native UI design. The application worker
is shared through the safe zabor-native library, whose forbid(unsafe_code) remains
unchanged. Existing Windows timezone calls are confined to the first-party
zabor-desktop-platform crate behind a safe interface; no new service or driver is added.

Опциональный собственный crate `rust/crates/zabor-native-ui` теперь отвечает за
генерацию Slint-кода из неизменённых исходников `zabor-native/ui/root.slint`. Native
конфигурация сохраняет его, гибрид не выбирает. Изменено владение сборкой,
не версия Slint, вариант лицензирования или дизайн native UI. Application worker
переиспользуется через безопасную zabor-native библиотеку с неизменным
forbid(unsafe_code). Существующие Windows-вызовы часового пояса изолированы в
собственном zabor-desktop-platform за безопасным интерфейсом; новых служб или драйверов нет.

Direct utility dependencies serde, serde_json, semver and png use MIT OR
Apache-2.0. System Segoe UI fonts are resolved from Windows, not redistributed.
The native client modules additionally use Tokio/tokio-util (MIT),
tokio-tungstenite/tungstenite (MIT OR Apache-2.0), reqwest (MIT OR Apache-2.0),
futures-util (MIT OR Apache-2.0), url (MIT OR Apache-2.0), zeroize
(Apache-2.0 OR MIT), thiserror (MIT OR Apache-2.0), base64 (MIT OR Apache-2.0),
image (MIT OR Apache-2.0), and rfd (MIT).
Native persistence/cryptography uses rusqlite (MIT, bundled SQLite in the public
domain), windows-dpapi (MIT OR Apache-2.0, user scope), fs2 (MIT OR Apache-2.0),
and RustCrypto p256, aes-gcm, hmac, sha2 (MIT OR Apache-2.0). getrandom
(MIT OR Apache-2.0) provides operating-system randomness. tempfile
(MIT OR Apache-2.0) is used by local tests and native atomic file saving.

The native shell's system tray and autostart live in the local
`zabor-desktop-platform` crate, which uses the Microsoft `windows` 0.62.2 crate
(MIT OR Apache-2.0) for the same Win32 APIs already bound by `zabor-input`.
No third-party tray, autostart or registry library is added; the icon is drawn
in code and no external icon file is redistributed.

Native media uses libwebrtc 0.4.0 / webrtc-sys 0.3.53 (Apache-2.0,
Copyright LiveKit, Inc.), <https://github.com/livekit/rust-sdks>, wrapping
the pinned `webrtc-a545de4` upstream SDK. The SDK's own `LICENSE.md` lists
WebRTC and bundled codec/crypto components and must accompany native packaging.
The bindings are used directly; no LiveKit cloud service is contacted.
The local `rust/vendor/webrtc-sys-0.3.53` copy restores the synthetic audio-device
queue when playback restarts after last-peer retirement. Only
`src/synthetic_audio_device.cpp` is modified; provenance and changes are recorded
in `PATCHES.md`, with upstream headers and `NOTICE.md` retained. The pinned SDK
and the user's Cargo registry are unchanged.
Windows voice capture/playback now uses explicit WASAPI device threads instead
of acquiring libwebrtc's platform audio device module; libwebrtc retains its
synthetic pumping for remote decoded audio.
The native audio work-in-progress also uses wasapi 0.26.0 (MIT),
<https://github.com/HEnquist/wasapi-rs>; deep_filter 0.5.7-pre at
`d375b2d8309e0935d165700c91da9de862a99c31` (MIT OR Apache-2.0);
and executes `DeepFilterNet3_ll_onnx.tar.gz` via ort/ort-sys 2.0.0-rc.15
(MIT OR Apache-2.0) and Microsoft ONNX Runtime 1.31.1 (MIT) with pre-bound
IoBinding buffers and telemetry disabled (`rust/vendor/tract-core-0.21.4` and
the Tract/ndarray runtime dependency were removed). RNNoise is bound through rnnoise2/rnnoise2-sys 0.1.2
(MIT), <https://github.com/wiiznokes/rnnoise-rs>, with upstream BSD-3-Clause
RNNoise code and the pinned model archive SHA-256
`4ac81c5c0884ec4bd5907026aaae16209b7b76cd9d7f71af582094a2f98f4b43`.
The local rnnoise2-sys copy selects untouched `denoise.c` and `rnn.c` from
RNNoise revision `2e3c812c62c32b3ac486c3cd4f4894e6f57d45fd`, matching the existing
WASM package's submodule and model architecture. Original sources and licences
remain present; source selection/provenance is recorded in its `ZABOR-PATCH.md`.
Silero reuses the existing MIT-licensed local model through ort/ort-sys
2.0.0-rc.15 (MIT OR Apache-2.0) and Microsoft ONNX Runtime 1.31.1 (MIT).
The verified runtime cache retains Microsoft's LICENSE and ThirdPartyNotices;
these must accompany the future native installer. ONNX Runtime 1.31.1 dynamically
requires the Microsoft Visual C++ 2015-2022 x64 runtime (`msvcp140.dll`,
`msvcp140_1.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`). ZABOR does not
redistribute these libraries; the private installer verifies their presence and
version and refuses installation when they are absent. ONNX telemetry is disabled.
Build-time preparation downloads the pinned public RNNoise archive from
the content-addressed tarballs.nixos.org cache, with media.xiph.org as a fallback,
and Microsoft's runtime package from NuGet, not user audio. Both RNNoise sources
must match the same pinned SHA-256 and length before compilation.
These local inference adapters and device threads/mixer are now connected to
native voice sessions. Physical AEC, hotplug, settings/microphone-test UI and
complete acceptance remain unfinished; they are not in published installers.
WASAPI route recovery retains the owning DSP thread and existing RTC tracks;
default fallback, bounded retries and stale-PCM guards are tested synthetically,
not accepted against physical devices. No new library or external service is added.
Native binding generation uses libclang 18.1.1 from the pinned Windows x64
PyPI wheel (Apache-2.0 with LLVM exceptions), with its licence retained in the
local build cache. It is a build-only tool, not an application runtime service
or a component added to the published Electron installers.
The copied Phosphor SVG paths in
`rust/crates/zabor-native/assets/icons/` originate from Phosphor Icons (MIT,
Copyright (c) 2020 Phosphor Icons, <https://github.com/phosphor-icons/react>);
the MIT text below applies. A complete platform-specific transitive licence
bundle remains part of native installer packaging work.

Нативное preview использует Slint/slint-build 1.18.1 по варианту GPL-3.0-only,
winit/femtovg/AccessKit и закреплённые в `rust/Cargo.lock` зависимости. Оно пока
не входит в опубликованные Electron beta-установщики. serde, serde_json, semver
и png лицензируются MIT OR Apache-2.0; Segoe UI берётся из системы Windows.
SVG-иконки происходят из Phosphor Icons (MIT, Copyright (c) 2020 Phosphor Icons).
Полный комплект лицензий транзитивных зависимостей должен войти в будущую
нативную поставку.

Нативные клиентские модули используют перечисленные выше сетевые, оконные и
графические библиотеки, а медиаядро — libwebrtc 0.4.0 / webrtc-sys 0.3.53
(Apache-2.0, LiveKit) с SDK `webrtc-a545de4`. SDK содержит собственный полный
`LICENSE.md`, который должен войти в нативную поставку. Облачный сервис LiveKit
не используется; захват и воспроизведение звука используют WASAPI Windows.
Локальная копия `rust/vendor/webrtc-sys-0.3.53` восстанавливает synthetic audio-device
queue при повторном запуске воспроизведения после удаления последнего peer.
Изменён только `src/synthetic_audio_device.cpp`; происхождение и правка описаны
в `PATCHES.md`, исходные заголовки и `NOTICE.md` сохранены. Закреплённый SDK
и общий Cargo registry пользователя не меняются.

Разрабатываемый нативный DSP использует wasapi 0.26.0 (MIT), DeepFilterNet
на указанной ревизии (`DeepFilterNet3_ll_onnx.tar.gz` исполняется через
ort/ort-sys 2.0.0-rc.15 (MIT OR Apache-2.0) и Microsoft ONNX Runtime 1.31.1
(MIT) с предвыделенным IoBinding; `rust/vendor/tract-core-0.21.4`, Tract,
ndarray удалены; Silero VAD из `src/renderer/public/silero_vad.onnx` также исполняется через ort с IoBinding) и
rnnoise2/rnnoise2-sys 0.1.2 (MIT) с RNNoise BSD-3-Clause (x86 RTCD SSE4.1/AVX2)
и закреплёнными весами.
Локальная копия rnnoise2-sys выбирает неизменённые `denoise.c` и `rnn.c` из
RNNoise `2e3c812c62c32b3ac486c3cd4f4894e6f57d45fd`, соответствующие submodule
существующего WASM-пакета и архитектуре его весов. Исходные файлы и лицензии
сохранены; выбор и проверенные хеши описаны в `ZABOR-PATCH.md` этой копии.
Телеметрия ONNX отключена. На этапе сборки из content-addressed кэша
tarballs.nixos.org (резервный источник — media.xiph.org) и NuGet загружаются
публичные закреплённые артефакты; звук пользователя не отправляется. Оба источника
RNNoise проверяются по одному закреплённому SHA-256 и размеру до компиляции.
Лицензии Microsoft должны войти в будущий установщик. ONNX Runtime 1.31.1
динамически требует Microsoft Visual C++ 2015-2022 x64 runtime (`msvcp140.dll`,
`msvcp140_1.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`). ZABOR не
распространяет эти библиотеки; частный установщик проверяет их наличие и версию
и отказывает в установке при их отсутствии. Эти адаптеры, потоки
устройств и микшер подключены к нативной голосовой сессии без platform ADM:
WASAPI работает на выделенных потоках, libwebrtc сохраняет synthetic pumping
для декодированного звука. Физическая приёмка AEC/hotplug, settings/mic-test UI
и полная совместимость ещё не завершены; опубликованные установщики не меняются.
Восстановление WASAPI-маршрута сохраняет owning DSP thread и RTC-треки;
default fallback, bounded retries и отзыв старого PCM проверяются синтетически,
не на физических устройствах. Новые библиотеки и внешние службы не добавляются.
Для генерации нативных bindings используется libclang 18.1.1 из закреплённого
Windows x64 PyPI wheel (Apache-2.0 с LLVM exceptions); его лицензия сохраняется
в локальном кэше сборки. Это инструмент сборки, а не служба приложения или
компонент опубликованных Electron-установщиков.

Для атомарного сохранения полученных файлов и локальных тестов используется tempfile
(MIT OR Apache-2.0). Это локальная библиотека, не внешний получатель данных.

## Native licence-text supplement (2026-11-09)

`licenses/native/supplements.json` supplies the 23 crate texts missing from the
previous packaging inventory and the exact Silero VAD model licence. Each entry
retains package/version, Cargo.lock checksum, published crate VCS revision,
immutable official URL, upstream Git blob, byte length and SHA-256. The native
package collector includes these texts by default; it also preserves the product
GPL licence, trademark notice, privacy notice and both original RU/EN agreements.
The offline checker is `scripts/native/packaging/check_supplements.py`.

The Slint helper crates const-field-offset/const-field-offset-macro 0.2.1 and
vtable/vtable-macro 0.5.0 use MIT OR Apache-2.0, Copyright © SixtyFPS GmbH.
Their upstream REUSE licence templates are preserved verbatim, including their
template placeholders; this attribution comes from the corresponding source
headers, not an invented copyright replacement. The main Slint framework remains
under ZABOR's GPL-3.0-only option. LiveKit's Apache NOTICE and AccessKit's Chromium
BSD notice are retained in addition to their licence texts. skia-bindings 0.153.3
was published with `dirty: true` in its VCS metadata; this is recorded, not hidden
or treated as proof that its entire archive equals that Git commit.

Silero's retained model is the exact official blob
`80c5592ef1f4c9ede3e357bbd02eb863358a6a9d` at upstream revision
`bfdc0193023f121ea5b3cc7b176dbed570a68a59`; its MIT licence is Copyright (c) 2020-present
Silero Team. The existing model SHA-256 and GPL/trademark obligations are unchanged.
Text completeness is not legal approval, publisher trust, installation permission
or complete-native acceptance; those gates remain closed.

`licenses/native/supplements.json` содержит отсутствовавшие тексты для 23 crates
и точную MIT-лицензию модели Silero. Сохранены версии, Cargo.lock checksums,
VCS-ревизии опубликованных crates, неизменяемые официальные URL, Git blobs,
размеры и SHA-256. Нативный сборщик включает supplement по умолчанию, а также
исходные GPL, товарный знак, уведомление о конфиденциальности и оба RU/EN соглашения.
Проверка выполняется локально, без установки зависимостей и без обращения к профилю.

Вспомогательные Slint crates используют MIT OR Apache-2.0, Copyright © SixtyFPS
GmbH; upstream REUSE-шаблоны сохранены без изменения. Основной Slint остаётся
по выбранному GPL-3.0-only варианту. Apache NOTICE LiveKit и BSD-уведомление
Chromium/AccessKit сохранены. `dirty: true` у опубликованного skia-bindings
учтён в provenance, а не скрыт. Модель Silero точно совпадает с указанным
официальным blob; её лицензия — MIT, Copyright (c) 2020-present Silero Team.
Полнота собранных текстов не означает юридического разрешения, доверия издателю,
разрешения на установку или полной приёмки нативного клиента.

## Rust client voicing module

- File: `src/renderer/public/rust-voicing/zabor_voicing.wasm`; size and SHA-256 are recorded in its adjacent `manifest.json`
- Own ZABOR code: `zabor-dsp` and the narrow `zabor-dsp-wasm` adapter, GPL-3.0-only
- Bundles the Rust standard-library/core/allocation code, MIT OR Apache-2.0, The Rust Project Developers, <https://github.com/rust-lang/rust>
- Copyright (c) 2010 The Rust Project Developers
- Purpose: block-based voicing autocorrelation inside the existing AudioWorklet; it does not replace DeepFilterNet, RNNoise, Silero, WebRTC codecs or the desktop shell
- No external Rust crates are used by this client WASM module. Benchmark-only server dependencies are not shipped with it.

## DeepFilterNet 3 — model weights

- File: `src/renderer/public/deepfilternet3/models/DeepFilterNet3_onnx.tar.gz`
- Native hybrid model: `rust/crates/zabor-native/assets/models/DeepFilterNet3_ll_onnx.tar.gz` (36 359 660 bytes, SHA-256 `5998e58e8ba0e09bb76986ef97b84afa065a571ef282d4a1222f341e3251cf3a`, executed via `ort` 2.0.0-rc.15 / Microsoft ONNX Runtime 1.31.1 with telemetry disabled; legacy native copy `DeepFilterNet3_onnx.tar.gz` removed);
  identical bytes and the same licence/copyright/provenance apply.
- Size: 7 983 136 bytes
- SHA-256: `c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616`
- Upstream: <https://github.com/Rikorose/DeepFilterNet> (`models/DeepFilterNet3_onnx.tar.gz`)
- Licence: MIT **or** Apache-2.0, at the recipient's option
- Copyright (c) 2021 Hendrik Schröter

The vendored file is byte-identical to the upstream blob (git object
`1c4f4ffe1015fbb4541433cf291234ca32338871`).

If you publish measurements obtained with this model, the upstream project asks that you cite:

> H. Schröter, T. Rosenkranz, A. Escalante-B., A. Maier, *DeepFilterNet: Perceptually
> Motivated Real-Time Speech Enhancement*, INTERSPEECH 2023.

## deepfilter-standalone

- JavaScript loader for the two files above, used at build time only
- Licence: MIT
- Upstream: <https://github.com/abdullahtalal1122/deepfilternet3-standalone-raw-audio-denoising>

## Silero VAD

- File: `src/renderer/public/silero_vad.onnx`
- Embedded directly into the native ORT speech analyzer (`SileroVadOrt` / `SileroSpeechGate`) without duplicating the model file;
  identical bytes and the same licence/provenance apply.
- Licence: MIT
- Upstream: <https://github.com/snakers4/silero-vad>

## RNNoise

- Bundled through the npm package `@timephy/rnnoise-wasm` (Apache-2.0),
  <https://github.com/timephy/rnnoise-wasm>
- RNNoise itself is BSD-3-Clause, Xiph.Org Foundation / Jean-Marc Valin,
  <https://gitlab.xiph.org/xiph/rnnoise>
- The full Apache-2.0 text is at <http://www.apache.org/licenses/LICENSE-2.0>

## ONNX Runtime Web

- Bundled through the npm package `onnxruntime-web` (static copies in `src/renderer/public/` were removed; hybrid runtime uses native ONNX Runtime DLLs)
- Licence: MIT, copyright (c) Microsoft Corporation
- Upstream: <https://github.com/microsoft/onnxruntime>

## WebRTC VAD (fvad-wasm)

The native work-in-progress uses webrtc-vad 0.4.0 (MIT),
<https://github.com/kaegi/webrtc-vad>, binding bundled libfvad/WebRTC VAD
(BSD-3-Clause). Its mode-2 decisions and 150 ms hangover are tested against
the existing WASM detector; this is a local activity detector, not content moderation.
The verified source is vendored in `rust/vendor/webrtc-vad-0.4.0`; its local
build patch namespaces internal C symbols to coexist with libwebrtc and avoids
a Git submodule download. Signal processing is unchanged; licences are preserved.
Нативный модуль использует webrtc-vad 0.4.0 (MIT) с libfvad/WebRTC VAD
(BSD-3-Clause); решения mode 2 и удержание 150 мс проверяются по WASM-эталону.
Это локальный детектор активности, а не модерация содержимого.
Проверенный upstream source сохранён в `rust/vendor/webrtc-vad-0.4.0`;
локальная правка сборки изолирует C-символы от libwebrtc и исключает загрузку
Git submodule, не меняя алгоритм и сохраняя исходные лицензии.

- Bundled through the npm package `@echogarden/fvad-wasm` (BSD-3-Clause),
  <https://github.com/echogarden-project/fvad-wasm>
- WebRTC VAD / libfvad itself is BSD-3-Clause, Daniel Pirch / The WebRTC project authors
- Purpose: standalone Google WebRTC Voice Activity Detection (mode 2) for local audio activity indication

## External services used at runtime

These are not bundled with the application; they are contacted over the network when
connections are established. They are listed here because they receive participants'
network addresses, which is disclosed in [PRIVACY.md](PRIVACY.md) section 7.

## STUN

- Default STUN servers configured in the client: `stun.l.google.com:19302`,
  `stun1.l.google.com:19302`, and `stun.cloudflare.com:3478`
- Operated by Google LLC and Cloudflare, Inc. respectively
- Purpose: discovering the public network address of a peer in order to establish a
  direct WebRTC connection
- The client also derives additional STUN servers from the TURN servers issued by the
  ZABOR server, when available

## TURN

- TURN credentials and server addresses are issued at runtime by the ZABOR backend
  server; no TURN provider is hard-coded in this repository
- Purpose: relaying encrypted traffic when a direct connection cannot be established
- The relaying node necessarily sees participants' network addresses

## SFU (Selective Forwarding Unit)

- SFU media node addresses and signalling are issued at runtime by the ZABOR backend
  server when a screen share has 3 or more active viewers (`>= 3`)
- Server component built with Pion WebRTC (`github.com/pion/webrtc/v4`, MIT Licence,
  copyright (c) 2018–2026 Sean DuBois and Pion contributors, <https://github.com/pion/webrtc>)
- Purpose: receiving a single screen-share upstream from the presenter and forwarding
  RTP packets in memory to 3 or more active viewers
- The SFU media node necessarily sees the network addresses of the presenter and
  subscribed viewers

## Native voice pipeline dependencies

- `rtrb` 0.3.6 (MIT / Apache-2.0): lock-free SPSC ring buffers for audio threads
- `rubato` 0.14.1 (MIT): sample-rate conversion at non-48 kHz WASAPI device boundaries
- `deep_filter` (`DeepFilterNet3`, rev `d375b2d8`, MIT / Apache-2.0): causal neural speech enhancement
- `rnnoise2` 0.1.2 (BSD-3-Clause): low-CPU recurrent speech denoiser
- `wasapi` 0.26.0 (MIT): shared-mode Windows audio engine (`IAudioClient3`, `StreamOption::Raw`)
- `libopus` (BSD-3-Clause, statically bundled inside `webrtc.lib`): 2.5/5/10 ms `RESTRICTED_LOWDELAY` CELT-Opus framing and PLC via `webrtc-sys-0.3.53`

## MIT licence text

Applies to every component above that is listed as MIT, with the copyright notice given in
that component's entry.

```
Permission is hereby granted, free of charge, to any person obtaining a copy of this
software and associated documentation files (the "Software"), to deal in the Software
without restriction, including without limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```
