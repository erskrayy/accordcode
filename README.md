# AccordCode

AccordCode — самостоятельное терминальное приложение на Rust для
API-чата и обсуждений Council. Настоящий Claude Code не входит в проект
и не требуется для обычного запуска; интеграция с отдельно
установленным Claude доступна отдельной командой. Пошаговая инструкция:
[docs/quickstart.md](docs/quickstart.md).

## Установка и первый запуск

```sh
cargo install --path crates/cli --locked
accordcode
```

Для локальной сборки с уже заполненным cargo-кэшем можно добавить
`--offline`. При первом запуске без активного подключения открывается
экран `Connections`. Нажмите `A`, выберите пресет провайдера (`AnyModel`,
`OpenRouter`, `Anthropic`, `OpenAI`, `Ollama` или `Custom`) и заполните
имя, базовый URL, протокол, модели, профиль клиента и API-ключ; `Tab`
переключает поля, стрелки меняют пресет/протокол/профиль, `Ctrl+S`
сохраняет. Ключ показывается маской и хранится в OS Secret Service, а не
в `connections.json`. В списке видны имя, модель и ID подключения. `E`
редактирует его, `M` выбирает модель по умолчанию, `D`/`Y` удаляет,
`Enter` делает активным. Форма показывает подсказку к активному полю.

Верхние вкладки `/chat`, `/connections`, `/council` переключают экраны
(те же команды работают из палитры `/`; `Ctrl+Q` закрывает приложение).
В чате `Enter` отправляет сообщение, `Ctrl+J` добавляет строку, `Shift+Tab`
циклически переключает режим: `trust this directory`, `auto mode on`,
`write mode on`, `plan mode on` и `council mode` (открывает Council).
`/` открывает палитру команд (`/help`, `/chat`, `/connections`,
`/council`, `/clear`, `/quit`), `↑`/`↓` листают историю ввода, `Esc`
останавливает ответ, `Ctrl+L` очищает историю. Верхний левый блок
показывает активное подключение, модель, протокол и текущий каталог,
нижняя строка — режим и подключение. Ответы подсвечивают inline-код и
блоки кода, а во время ожидания показывают спиннер. Моделям не
предоставляются инструменты доступа к файлам или оболочке. Прежний
построчный режим: `accordcode --plain` (`/connections`, `/council`,
`/reset`, `/exit`).

В Council введите `help`, чтобы увидеть команды. Например:
`start 1 <id>:<model> <id>:<model> -- <task>`. Итог ведущего остаётся
черновиком; обсуждение можно остановить, возобновить после перезапуска
и загрузить отдельно. Сессии сохраняются в
`<storage>/council-sessions/`.

По умолчанию хранилище находится в
`${XDG_DATA_HOME:-$HOME/.local/share}/accordcode/connections`. Другой
каталог задаётся через `accordcode --storage <dir>` или переменную
`ACCORDCODE_STORAGE`.

## Проверки и CI

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline --quiet
node --check plugin/hooks/register.js
```

GitHub Actions workflow `.github/workflows/ci.yml` запускает fmt, clippy,
проверку синтаксиса plugin JS и workspace-тесты на Ubuntu с Rust 1.99.1.
Live API в тестах и CI не используются; opt-in тесты с установленным
Claude помечены `ignored`. Тесты и локальные smoke-сценарии используют
фиктивные ключи, fake SecretStore или loopback HTTP mock.

Объявленный MSRV — Rust 1.89 (стандартная файловая блокировка), edition
2024; проверки fmt/clippy/тесты выполнены на 1.99.1 и на 1.89.0.
Зависимости закреплены точно в `Cargo.toml` и `Cargo.lock`.

## Хранилище и секреты

Поддерживается Linux/Unix. `FileConnectionStore` создаёт приватный
каталог `0700`, metadata `0600` и атомарно записывает `connections.json`
(`version: 1`, профили, `pending_cleanup`, выбранное подключение).
Секреты хранятся только в OS Secret Service через
`/usr/bin/secret-tool` и `/usr/bin/gdbus`; открытого fallback нет.
Приёмка с фиктивными ключами в изолированном GNOME Keyring через
отдельный D-Bus прошла: добавление, хранение, чтение, rekey, удаление
через CLI и панель, отсутствие ключей и auth-записей в `connections.json`,
права 0700/0600. Дополнительно проверены блокировка/разблокировка
временного keyring, ошибки при заблокированном сервисе и недоступном
D-Bus, metadata-only `list`, журнал `pending_cleanup` с `retry-cleanup`
после разблокировки; открытых фиктивных значений в файлах временного
keyring не было. Пользовательский или зашифрованный keyring, backups,
реальные ключи и live-провайдеры не проверялись; реальные ключи до
отдельной приёмки вводить не следует. Перед использованием проверяйте
`cleanup_pending` и `retry-cleanup` после ошибок очистки. Контракты,
блокировки и восстановление журнала — в [docs/contracts.md](docs/contracts.md)
и [docs/session-format.md](docs/session-format.md).

## Claude Code (необязательно)

Установите настоящий Claude Code отдельно по официальной инструкции
<https://code.claude.com/docs/en/setup>. AccordCode не копирует и не
изменяет его файлы. Команда

```sh
accordcode claude <storage-directory> [connection-id] [-- <Claude args>]
```

запускает native Claude через loopback gateway с временным приватным
settings-файлом (только process token, не upstream key) и собственным
plugin-каталогом с `/accord-connections` и `/accord-council`. Без
`connection-id` используется активное подключение. Для native Claude
нужно подключение `Anthropic Messages` с профилем `Default` или
`Claude Code`; native → OpenAI явно `Unsupported`. Детали, границы и
ручные сценарии — в [docs/claude-integration.md](docs/claude-integration.md).

## Совместимость и статус

Матрица профилей и протоколов: [docs/compatibility.md](docs/compatibility.md).
Кратко: нормализованный путь поддерживает `Default` на всех трёх
API-протоколах, `ClaudeCode` на `Anthropic Messages`, `Codex` на
`OpenAI Responses` и `OpenCode` на всех трёх; профили переиспользуют
общие кодировщики без эмуляции клиентов. `ClaudeCode` также работает как
отдельный native Anthropic-маршрут. Обычный чат и Council принимают пары
по той же матрице. OAuth не реализован и вынесен в
[docs/backlog.md](docs/backlog.md). Ручная приёмка нативных панелей
Claude Code 2.1.346 (`/accord-connections`, `/accord-council`, permissions,
handoff и восстановление после перезапуска) выполнена на Linux с Rust
1.99.1, изолированным GNOME Keyring, фиктивными ключами и loopback mock;
отдельно проверены Codex CLI 0.179.0 и OpenCode v2.6.4 на loopback mock,
а также `rekey`, удаление через панель и сбои временного keyring.
Реальные ключи и live API, пользовательский/зашифрованный keyring и
backups, другие ОС и полные возможности клиентов вне нормализованного
контракта остаются непроверенными.

AccordCode — самостоятельный проект: исходный OpenCode и отдельно
устанавливаемый Claude Code не входят в workspace. Собственный код
публикуется с сохранением всех прав (`LICENSE`, `publish = false`);
cargo-пакеты не публикуются в crates.io. Поведение Council написано на
Rust заново по MIT-лицензированному образцу из форка OpenCode, уведомление
об авторстве сохранено в
[docs/notices/opencode-MIT.txt](docs/notices/opencode-MIT.txt). Полный
перечень происхождения и лицензий:
[docs/source-inventory.md](docs/source-inventory.md).
