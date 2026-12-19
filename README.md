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
экран `Connections`. Нажмите `A`, заполните имя, базовый URL, протокол,
модели, профиль клиента и API-ключ; `Tab` переключает поля, стрелки
меняют протокол/профиль, `Ctrl+S` сохраняет. Ключ показывается маской и
хранится в OS Secret Service, а не в `connections.json`. В списке видны
имя, модель и ID подключения. `E` редактирует его, `M` выбирает модель
по умолчанию, `D`/`Y` удаляет, `Enter` делает активным.

`F1` открывает чат, `F2` — подключения, `F3` — Council, `Ctrl+Q`
закрывает приложение. В чате `Enter` отправляет сообщение, `Esc`
останавливает ответ, `Ctrl+L` очищает историю. Модели не даются
инструменты доступа к файлам или оболочке. Прежний построчный режим:
`accordcode --plain` (`/connections`, `/council`, `/reset`, `/exit`).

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
2024; фактическая проверка выполнена на 1.99.1. На 1.89 не проверялось.
Зависимости закреплены точно в `Cargo.toml` и `Cargo.lock`.

## Хранилище и секреты

Поддерживается Linux/Unix. `FileConnectionStore` создаёт приватный
каталог `0700`, metadata `0600` и атомарно записывает `connections.json`
(`version: 1`, профили, `pending_cleanup`, выбранное подключение).
Секреты хранятся только в OS Secret Service через
`/usr/bin/secret-tool` и `/usr/bin/gdbus`; открытого fallback нет.
Приёмка с фиктивными ключами в изолированном GNOME Keyring через
отдельный D-Bus прошла: добавление, хранение, чтение, выбор и удаление,
отсутствие ключей и auth-записей в `connections.json`, права 0700/0600.
Заблокированный или пользовательский keyring, шифрование at rest, сбои
vault/backups и live-провайдеры не проверялись; реальные ключи до
отдельной приёмки вводить не следует. Перед использованием проверьте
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
API-протоколах и `ClaudeCode` на `Anthropic Messages` (общий кодировщик,
без эмуляции Claude Code); `ClaudeCode` также работает как отдельный
native Anthropic-маршрут, а `Codex` и `OpenCode` не проверены
установленными клиентами и возвращают `Unsupported` при исполнении.
Обычный чат и Council принимают `Default` и `ClaudeCode` на Anthropic
Messages. OAuth не реализован и вынесен в [docs/backlog.md](docs/backlog.md).
Ручная приёмка нативных панелей Claude Code 2.1.346
(`/accord-connections`, `/accord-council`, permissions, handoff и
восстановление после перезапуска) выполнена на Linux с Rust 1.99.1,
изолированным GNOME Keyring, фиктивными ключами и loopback mock.
Реальные ключи и live API, заблокированный/пользовательский keyring и
шифрование at rest, Rust 1.89 и другие ОС остаются непроверенными.

AccordCode — самостоятельный проект: исходный OpenCode и отдельно
устанавливаемый Claude Code не входят в workspace. Собственный код
публикуется с сохранением всех прав (`LICENSE`, `publish = false`);
cargo-пакеты не публикуются в crates.io. Поведение Council написано на
Rust заново по MIT-лицензированному образцу из форка OpenCode, уведомление
об авторстве сохранено в
[docs/notices/opencode-MIT.txt](docs/notices/opencode-MIT.txt). Полный
перечень происхождения и лицензий:
[docs/source-inventory.md](docs/source-inventory.md).
