# Legacy — архивная Electron-версия ZABOR

Эта папка содержит архивную Electron-версию приложения и не используется в разработке, сборке и релизе основного ZABOR.

Основное приложение — гибридное:

- `src/renderer/` — React/TypeScript-интерфейс (используется гибридной сборкой);
- `src-tauri/` — Tauri/WebView2-оболочка и Rust-команды;
- `rust/` — Rust workspace (media/DSP/network core);
- `scripts/hybrid/` — сборка, dev-режим и проверки гибрида.

В `Legacy/` перенесены Electron-часть и связанные с ней файлы:

- `Legacy/src/main/`, `Legacy/src/preload/`, `Legacy/src/shared/` — Electron main/preload;
- `Legacy/src/renderer/` — Electron-only движок рендерера (legacy `signalr`, `webrtc`, `chatPeer`, `chatDb`, `useChatStore`, аудио-пайплайн и точка входа `main.tsx`);
- `Legacy/electron.vite.config.ts`, `Legacy/electron-builder.*.cjs`, `Legacy/build.cmd`, `Legacy/dev-app-update.yml`;
- `Legacy/scripts/` — Electron-скрипты сборки, релиза и генерации ассетов;
- `Legacy/build/` — NSIS-скрипты, C#-хелперы и лицензии Electron-сборки;
- `Legacy/tests/` — Electron-тесты и их mock-хелперы;
- `Legacy/.vscode/launch.json` — конфигурации запуска Electron из VS Code;
- `Legacy/sync.bat`, `Legacy/out/`, `Legacy/dist-electron/`, `Legacy/client-release-approval.json` — старые dev-скрипты и артефакты Electron.

Папка хранится как память и пример реализаций отдельных функций. Код из `Legacy/` запрещено подключать к основной гибридной сборке. Общий React/TypeScript-интерфейс остаётся в `src/renderer/` основного дерева, поскольку его использует гибридная версия; для типизации гибридных адаптеров в основном дереве оставлены сгенерированные type-only контракты `*.d.ts` для перенесённых движков.
