# Быстрый старт AccordCode

AccordCode — самостоятельное терминальное приложение на Rust для
API-чата и обсуждений Council. Настоящий Claude Code не входит в проект
и не требуется для обычного запуска. Он нужен только для отдельной
команды `accordcode claude`.

## Требования

- Linux/Unix. Используются Unix-сокеты, `nix`, права `0700/0600` и
  системный Secret Service. Другие ОС не проверялись.
- Rust toolchain `1.99.1` (закреплён в `rust-toolchain.toml`).
  Объявленный MSRV — `1.89`; проверки fmt/clippy/тесты на `1.89.0`
  прошли.
- `/usr/bin/secret-tool` и `/usr/bin/gdbus`, доступный разблокированный
  OS Secret Service (например, GNOME Keyring). Открытого текстового
  fallback для ключей нет.
- Для необязательной интеграции — отдельно установленный настоящий
  `claude` в `PATH`.

## Установка

```sh
git clone https://github.com/erskrayy/accordcode.git
cd accordcode
cargo install --path crates/cli --locked
accordcode --version
```

Если зависимости уже есть в локальном cargo-кэше, добавьте `--offline`.
Пакеты не публикуются в crates.io; собирается локальный бинарник
`accordcode`.

## Первый запуск и подключения

```sh
accordcode
```

По умолчанию хранилище находится в
`${XDG_DATA_HOME:-$HOME/.local/share}/accordcode/connections`. Другой
каталог задаётся через `accordcode --storage <dir>` или переменную
`ACCORDCODE_STORAGE`. Каталог должен быть приватным (`0700`).

Если активного подключения нет, сразу открывается экран `Connections`
(также доступен по `/connections` из чата):

1. Нажмите `A` (или `a`) — откроется форма. В начале формы выберите
   пресет провайдера (`Custom`, `AnyModel`, `OpenRouter`, `Anthropic`,
   `OpenAI`, `Ollama`) стрелками `←`/`→`: он подставит базовый URL,
   протокол и имя.
2. Заполните имя, базовый URL API, протокол (`OpenAI Chat Completions`,
   `Anthropic Messages`, `OpenAI Responses`), модели через запятую
   (первая — модель по умолчанию), профиль клиента и API-ключ.
3. `Tab`/`Shift+Tab` переключают поля, `←`/`→` меняют пресет,
   протокол и профиль. Для обычного запуска с любым API-протоколом
   выбирайте профиль `Default`; проверенные пары: `Claude Code` с
   `Anthropic Messages`, `Codex` с `OpenAI Responses`, `OpenCode` с
   любым из трёх протоколов. Профиль фиксирует совместимость и не
   эмулирует клиент.
4. `Ctrl+S` (или `Enter` в поле API key) сохраняет. Ключ вводится и
   вставляется с маской, в `connections.json` попадает только ссылка на
   него.

При перемещении по форме строка подсказки над полями (в компактном
терминале — под ними) объясняет назначение активного поля и допустимый
формат.

В списке подключений видны имя, профиль, протокол, первая модель и ID.
Первое сохранённое подключение автоматически становится активным.
Доступны:

- `Enter` — сделать подключение активным для следующих запусков;
- `E` — редактировать свойства и при необходимости заменить ключ;
- `M` — выбрать модель по умолчанию (она перемещается в начало списка);
- `D`, затем `Y` — удалить подключение и его ключ;
- `Esc` — вернуться к чату.

Адрес API должен быть абсолютным `HTTPS`; `HTTP` разрешён только для
loopback (`127.0.0.1`, `localhost`, `[::1]`).

## Чат

Перейдите в чат командой `/chat` (или из палитры `/`). Введите текст и
нажмите `Enter`; `Ctrl+J` (а также `Shift+Enter`, `Alt+Enter` или
`Ctrl+Enter`) добавляет перенос строки. `Esc` останавливает текущий
ответ, `Ctrl+L` очищает историю, `PgUp`/`PgDn` прокручивают переписку,
`↑`/`↓` листают историю отправленных сообщений, а `←`/`→`, `Home`/`End`,
`Ctrl+W` и `Ctrl+U`/`Ctrl+K` редактируют строку. `Ctrl+Q` закрывает
приложение.

`Shift+Tab` переключает встроенные режимы: `trust this directory`,
`auto mode on` (обычный чат), `write mode on`, `plan mode on` и
`council mode` (открывает экран Council). Режим отображается в нижней
строке и добавляет соответствующий system prompt к запросам чата;
инструменты доступа к файлам или оболочке моделям не предоставляются.
Команды `/chat`, `/connections`, `/council` дублируют одноимённые
пункты палитры. В транскрипте показываются ответы ассистента; введённые
сообщения остаются в контексте диалога.

Наберите `/`, чтобы открыть палитру команд (`↑`/`↓` — выбор, `Tab` —
дополнение, `Enter` — запуск, `Esc` — закрыть): `/help` открывает
справку по клавишам, `/chat`, `/connections` и `/council` переключают
экраны, `/clear` очищает историю, `/quit` закрывает приложение. В
ответах inline-код в обратных кавычках выделяется цветом, а блоки в
тройных обратных кавычках показываются моноширинной подложкой; во время
ответа видны спиннер, время ожидания и позиция остановки. История живёт
в памяти до выхода или смены подключения.

## Council

Команда `/council` (или режим `council mode` по `Shift+Tab`) открывает
Council. Введите `help`, чтобы увидеть команды:

```text
start <rounds> <id[:model]> <id[:model]> [id[:model] ...] -- <task>
status
stop
resume
restore <discussion-id>
transcript [discussion-id]
```

Нужны 2–4 подключения (ID видны в `Connections`) и 1–2 раунда критики. Первый
участник — ведущий. Если модель не указана после `:`, берётся первая
модель подключения. Council принимает пары по матрице: `Default` и
`OpenCode` с любым из трёх протоколов, `Claude Code` с
`Anthropic Messages`, `Codex` с `OpenAI Responses`. Участники не
получают инструменты; итог ведущего — черновик, а не выполнение действий.

Экран обновляется автоматически; пустой `Enter` обновляет статус, а
вывод `help`/`transcript` не затирается фоновым опросом. Обсуждения и
checkpoint сохраняются в
`<storage>/council-sessions/<id>.json` (каталог `0700`, файлы `0600`).
После перезапуска используйте `restore <id>` и при необходимости
`resume`: возобновляются только незавершённые вызовы. Формат и
состояния handoff описаны в [session-format.md](session-format.md).

## Режим без TUI и CLI подключений

`accordcode --plain` (или запуск с перенаправленным stdin/stdout)
открывает построчный режим: `/connections`, `/council`, `/reset`,
`/exit` и обычные сообщения.

Операции с подключениями доступны отдельно:

```sh
accordcode connections <storage> list
accordcode connections <storage> add
accordcode connections <storage> edit <id>
accordcode connections <storage> rekey <id>
accordcode connections <storage> delete <id>
accordcode connections <storage> activate <id>
accordcode connections <storage> model <id> <model-id>
accordcode connections <storage> check <id>
accordcode connections <storage> retry-cleanup
```

`add`, `edit` и `rekey` читают API-ключ из `/dev/tty` со скрытым эхом.
`check` делает только явный `GET` к model-list endpoint (без inference);
успех подтверждает доступ к этому endpoint, но не проверяет конкретную
модель. Команды `connections` требуют, чтобы хранилище не было занято
запущенным TUI или Claude-сеансом.

## Интеграция с настоящим Claude Code (необязательно)

Установите Claude Code отдельно по официальной инструкции
<https://code.claude.com/docs/en/setup>. AccordCode не копирует, не
изменяет и не распространяет его файлы. Для подключения нужно
сохранённое подключение `Anthropic Messages` с профилем `Default` или
`Claude Code`:

```sh
accordcode claude <storage-directory> [connection-id] [-- <Claude args>]
```

Без `connection-id` используется активное подключение. Gateway слушает
только loopback, а AccordCode создаёт во временном приватном каталоге
собственный plugin с командами `/accord-connections` и `/accord-council`;
после выхода каталог удаляется. Глобальные настройки Claude не
меняются. `--settings`/`--setting-sources` в дополнительных аргументах
запрещены, чтобы не перекрыть маршрутизацию.

- `/accord-connections` — список, редактирование свойств, выбор
  активного подключения/модели, удаление, проверка соединения. Для
  добавления подключения и смены ключа закройте Claude и используйте
  `accordcode connections ... add` / `rekey`.
- `/accord-council` — настройка участников, живой прогресс, stop/resume,
  полный transcript по запросу и `Pass to execution` с подтверждением
  вставки черновика в поле ввода Claude (без отправки сообщения).

Подробности и ручные сценарии: [claude-integration.md](claude-integration.md).

## Секреты и приватность

- Ключи хранятся только в OS Secret Service через `secret-tool`; в
  metadata, сессиях, argv, логах и сообщениях об ошибках их нет.
- `connections.json` и файлы Council-сессий создаются с правами `0600`
  в каталоге `0700`; запись атомарная.
- Не коммитьте `.local/`, `.claude/`, `connections.json`, сессии и ключи:
  они перечислены в `.gitignore`.
- При ошибке очистки старого ключа показывается предупреждение; запустите
  `retry-cleanup` после освобождения хранилища.
- В тестах и CI используются только фиктивные ключи и loopback mock.
  Платные/live API-вызовы не выполняются.

## Проверки

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline --quiet
node --check plugin/hooks/register.js
```

В CI (`.github/workflows/ci.yml`) те же шаги выполняются без `--offline`
на Ubuntu с Rust `1.99.1`; live API не используются. Opt-in тесты с
установленным Claude помечены `ignored` и в CI не запускаются.

Локально с фиктивным ключом и loopback mock проверены: TUI-добавление и
удаление подключений, подсказки полей формы, выбор профиля, палитра `/`
и `/help`, многострочный ввод, история и редактирование строки,
выделение inline/block кода, спиннер и остановка ответа, чат, Council с
двумя подключениями и разными профилями (`Default` и `Claude Code` на
Anthropic Messages),
смешанные API-протоколы под `Default`, автообновление прогресса,
kill/restart с возобновлением только незавершённых вызовов,
восстановление сессии и `check` через model-list. В настоящем Claude Code
2.1.346 под Linux с отдельным D-Bus и временным GNOME Keyring пройден
полный сценарий `/accord-connections` и `/accord-council`: список,
редактирование и `Check connection`, смена профиля, выбор активного
подключения и модели, два раунда Council, ошибка участника и Resume без
повторного запроса завершённого ответа, Stop/Resume, полный transcript,
Pass to execution с сохранением черновика, штатные permissions allow/deny,
перезапуск с активным вторым подключением и восстановление confirmed
handoff без повторной вставки, обычный чат через mock, удаление ключей из
keyring и аудит прав/отсутствия секретов в metadata. Дополнительно
проверены `rekey` со скрытым вводом, удаление неактивного подключения
через панель с подтверждением (и отказ удалить активное),
блокировка/разблокировка временного GNOME Keyring, ошибки
vault/недоступного D-Bus, metadata-only `list`, журнал `pending_cleanup`
и `retry-cleanup` после разблокировки. Установленные Codex CLI 0.179.0 и
OpenCode v2.6.4 отдельно проверены на loopback mock с фиктивными ключами
и базовым текстовым SSE с usage (Codex — Responses; OpenCode — все три
протокола). Проверки workspace на Rust 1.89.0 прошли. Автотест
`crates/claude-bridge/tests/council_session.rs` покрывает разные профили,
смешанные подключения, Council, итог, один подтверждённый handoff,
перезапуск, неопределённый handoff и отсутствие ключа или подключения.
Реальные ключи и live-провайдеры не проверялись.

## Ограничения

- Только API-key (`ApiKey`); OAuth и подписанный клиент не реализованы.
- Native Claude → OpenAI Chat/Responses явно `Unsupported` (HTTP 501 до
  upstream); поддержано только native Anthropic Messages.
- Нормализованный путь поддерживает `Default` на всех трёх протоколах,
  `ClaudeCode` на `Anthropic Messages`, `Codex` на `OpenAI Responses` и
  `OpenCode` на всех трёх; `ClaudeCode` также используется для нативного
  Claude. Неподдерживаемые пары возвращают `Unsupported`.
- Council и обычный чат не исполняют инструменты и не изменяют файлы
  проекта. `Pass to execution` только вставляет черновик в Claude.
- Реальные ключи и live API, пользовательский или зашифрованный OS
  keyring и backups, другие ОС, а также полные возможности Codex/OpenCode
  вне нормализованного контракта не проверялись. Матрица профилей и
  версии клиентов: [compatibility.md](compatibility.md).

## Документация

- [README](../README.md) — обзор.
- [contracts.md](contracts.md) — контракты, storage, transport, gateway.
- [claude-integration.md](claude-integration.md) — интеграция с Claude.
- [session-format.md](session-format.md) — формат сессий Council и восстановление.
- [compatibility.md](compatibility.md) — профили и протоколы.
- [source-inventory.md](source-inventory.md) — происхождение и лицензии.
- [backlog.md](backlog.md) — OAuth и отложенные проверки.
