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
Мышь в `/connections`: клик по карточке выбирает подключение, повторный
клик по выбранной карточке делает его активным; клик по модели в списке
моделей назначает её основной; клик по полю формы фокусирует его, кнопки
удаления (`Delete`/`Cancel`) нажимаются мышью.

Команды `/chat`, `/connections`, `/council` переключают экраны (они
работают из палитры `/`; `Ctrl+Q` закрывает приложение).
При запуске полноэкранного TUI в незнакомом каталоге появляется запрос
`Trust this directory?` с кнопками `Yes, trust (y)` и `No, exit (n)`:
`Yes` сохраняет каталог (вместе с дочерними) в `trusted_directories`
в `config.json`, `No` закрывает приложение. Повторно для доверенного
каталога запрос не показывается.
В чате `Enter` отправляет сообщение, `Shift+Enter` добавляет строку
(`Ctrl+J` — fallback), `Shift+Tab` циклически переключает режим:
`auto mode on`, `write mode on`, `plan mode on`. Council — отдельный
экран, он открывается только командой `/council` (или алиасом `/arena`)
и не входит в цикл `Shift+Tab`; на экране Council `Shift+Tab` так же
переключает `auto` / `write` / `plan` для запуска Council. `auto mode`
не спрашивает подтверждений для чтения, правок и обычных команд —
только для разрушительных shell-команд (`rm`, `rmdir`, `unlink`,
`git reset --hard`, `find -delete` и т.п.); `write mode` разрешает
только чтение и `edit_file` (shell-команды отключены), `plan mode` —
только чтение и план. В Council: `auto` даёт полные инструменты с
подтверждением разрушительных команд, `write` — только `edit_file` без
shell, `plan` — read-only планирование без Implementer/Reviewer и без
изменения файлов. `Esc` останавливает ответ и дочерние команды `bash`,
`Ctrl+L` очищает историю. Мышь выделяет и копирует любой видимый текст
на любом экране — транскрипт, шапку, футер, панели, палитру, пикеры,
подсказки и модальные окна (OSC 52 + системный буфер; двойной клик —
слово, тройной — строка, `Shift+драг` — нативное выделение, колесо —
скролл); драг по кликабельной строке выделяет текст, а короткий клик
срабатывает на отпускании кнопки. `Ctrl+C` копирует выделение или
останавливает генерацию. Кликабельны стрелки `▸`/`▾` у `thinking`,
вызовов инструментов, их результатов и шагов Council (открыть/скрыть
детали), строки палитры команд, кнопки разрешений (`Allow`/`Deny`/
`Always allow`/`Always deny`/`Stop`; также `←`/`→` и `Enter`), режим в
футере и подключение справа (открывает `/connections`). Ответы
стримятся, блок `thinking` сворачивается после завершения, а под
ответом показываются `t/s` и `thought <сек>`. Большие счётчики токенов
в выводе сокращаются: `1000` → `1k`, `1200` → `1.2k`, `128000` → `128k`,
`1000000` → `1M`. Вывод команд оформляется отдельным блоком, ответы
поддерживают markdown (заголовки, списки, цитаты, inline-код и
code blocks).

Агентный цикл поддерживает инструменты `read_file`, `edit_file`, `glob`,
`grep`, `bash`, `todo_write` с правилами allow/deny и запоминанием
правил (`/permissions`); запрос разрешения в `auto mode` возникает
только для разрушительных shell-команд. `edit_file` делает
search-replace с фаззи по пробелам и отчётом при промахе. История и события пишутся append-only JSONL в
`<storage>/sessions/`. Команды (`/` — палитра из единого реестра):
`/help`, `/init`, `/memory`, `/plan`, `/arena`, `/arena-view`, `/roles`,
`/diff`, `/permissions`, `/model`, `/agents`, `/todo`, `/context`,
`/compact`, `/cost`, `/sessions`, `/resume`, `/rewind`, `/fork`,
`/export`, `/clear`, `/hooks`, `/config`, `/status`, `/doctor`, `/exit`.
`/council` — алиас `/arena`; `/quit` и `/reset` оставлены скрытыми
алиасами. `/sessions` и `/resume` без аргументов открывают интерактивный
выбор сессии в стиле Codex CLI: список с поиском, временем обновления,
каталогом и моделью, панель предпросмотра переписки, `↑`/`↓`, `Enter`
для продолжения и `Esc` для возврата; `/resume <id>` продолжает сессию
сразу. `/model` без аргументов открывает поисковый выбор модели по всем
подключениям (фильтр по названию модели или провайдера, `↑`/`↓`,
`Enter`, `Esc`); выбор другого подключения переключает его и модель,
не сбрасывая текущую переписку. Флаги запуска: `agent [prompt]`,
`--print "<prompt>"`, `--arena`, `--plan`, `resume [<id>]`,
`--resume [<id>]`, `--continue`, `--cwd`, `--model`, `--budget`.
`accordcode resume` или `accordcode --resume` без ID открывает выбор
сессии при запуске. Прежний построчный режим: `accordcode --plain`.

Модели подхватываются автоматически из `{base_url}/models` (fallback
`/v1/models`), кэшируются в `connections.json` и обновляются в фоне;
в форме подключения доступны пресеты, профиль клиента (`Default`,
`Claude Code`, `Codex`, `OpenCode`) и произвольные HTTP-заголовки.
`/connections test` (и `T` в TUI) показывает эффективные заголовки
последнего запроса.

Council выполняется отдельным экраном (`/council` с задачей или пустой
ввод, либо `/arena "<task>" [--budget <tokens|$>] [--no-review]`) и
подчиняется выбранному на нём режиму `auto` / `write` / `plan` (см.
выше). Фазы: Planner (JSON-план) → Critic (APPROVE/REVISE) → один раунд
правок → Implementer (реальные правки файлов через те же инструменты) →
Reviewer (видит дифф, только blocking) → один раунд фиксов; в `plan`
режиме Council останавливается после планирования и не меняет файлы.
В UI и при возобновлении сессии каждая фаза показывает понятный
заголовок роли, раскрываемое `thinking` (по умолчанию раскрыто в
Council), сворачиваемый список шагов с вызовами инструментов и их
выводом, отформатированный план (Steps / Files to touch / Risks),
итоговый текст и метрики; внутренние служебные сообщения фаз не
засоряют обычный транскрипт чата. `/roles` настраивает модели и
температуры, `/arena-view` открывает двухпанельный live-просмотр.
`Esc` прерывает весь прогон, `Ctrl+Esc` — только текущую фазу; бюджет и
отчёт по ролям (с сокращёнными токенами) сохраняются в сессии.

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
