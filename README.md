# AccordCode

AccordCode — ИИ-ассистент для работы с кодом в терминале, браузере и приложении для Linux. Он читает и меняет файлы, запускает команды и помогает составить план правок. В режиме Council одну задачу обсуждают несколько моделей.

## Быстрый старт

Для Linux нужны Rust, `secret-tool`, `gdbus` и разблокированное хранилище Secret Service (например, GNOME Keyring). Claude Code устанавливать не нужно.

```sh
git clone https://github.com/erskrayy/accordcode.git
cd accordcode
cargo install --path crates/cli --locked
```

Запустите `accordcode` в каталоге своего проекта. Подтверждайте доверие только к знакомым каталогам: оно распространяется и на вложенные папки.

1. На экране `Connections` нажмите `A` и выберите провайдера.
2. Укажите модель и API-ключ. Нажмите `Ctrl+S`, затем `Enter`, чтобы активировать подключение.
3. В чате введите задачу и нажмите `Enter`. Например: «Найди, где обрабатываются аргументы CLI, и объясни, как добавить новый флаг».

## Приложение для Linux

Для запуска из исходников установите [зависимости GTK и WebKitGTK](desktop/README.md) и выполните в корне репозитория:

```sh
cargo build --locked --bin accordcode
desktop/accordcode-desktop.sh --cwd "$PWD"
```

Нажмите `Ctrl+,`, чтобы выбрать язык, тему и режим новых задач. В разделе «Подключения» можно добавить API-профиль. Для проверки через Council создайте задачу или откройте прошлое обсуждение из истории.

## Управление в терминале

`Shift+Tab` переключает режимы:

- `plan` — только чтение и планирование.
- `write` — правки с подтверждением, без команд оболочки.
- `auto` — разрешённые инструменты выполняются без подтверждения.

`/connections` — сменить подключение или модель · `/council` — обсудить задачу · `/chat` — вернуться в чат · `Esc` — остановить ответ · `Ctrl+Q` — выйти.

## Документация

- [Приложение для Linux](desktop/README.md) · [Веб-интерфейс, HTTP API и SDK](docs/platform.md)
- [Установленные Codex CLI, Claude Code и OpenCode, API-подключения и протокол для desktop](docs/native-providers.md)
- [Установка и настройка](docs/quickstart.md) · [Инструменты, Council и диагностика](docs/usage.md)
- [Настройки проекта](docs/config-layers.md) · [Запуск без интерфейса](docs/headless.md) · [Интеграция с Claude Code](docs/claude-integration.md)
- [Лицензия](LICENSE) · [Источники и лицензии компонентов](docs/source-inventory.md) · [Уведомление MIT для OpenCode](docs/notices/opencode-MIT.txt)
