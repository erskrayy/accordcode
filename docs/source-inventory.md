# Происхождение файлов и лицензии

MIT в корневом `LICENSE` относится к собственному коду AccordCode. Он не заменяет лицензии и уведомления сторонних компонентов.

| Материал | Использование |
| --- | --- |
| AccordCode | Собственный код под MIT: [LICENSE](../LICENSE). |
| Зависимости из Cargo.lock | Подключаются через Cargo и сохраняют собственные лицензии. |
| OpenCode | Существующее [уведомление MIT](notices/opencode-MIT.txt) сохраняется. |
| xterm.js и addon-fit | Вендорные файлы в Android сохраняют оригинальные уведомления: [xterm](../android/app/src/main/assets/terminal/LICENSE-xterm), [fit](../android/app/src/main/assets/terminal/LICENSE-fit). |
| QEMU, Termux-пакеты, firmware и Linux guest | Сохраняют собственные лицензии и требования к исходникам; см. [нативную упаковку](../android/native-qemu/README.md) и [воспроизводимость исходников](../android/native-qemu/SOURCE-REBUILD.md). |
| Headless JACK shim | Собственная реализация со своим существующим [MIT License](../android/native-qemu/headless/LICENSE). |
| Официальные Claude Code, Codex и OpenCode | Устанавливаются отдельно; их бинарники не перелицензируются AccordCode. |
