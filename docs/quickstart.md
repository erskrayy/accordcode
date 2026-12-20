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

При запуске полноэкранного TUI в незнакомом каталоге сначала появляется
запрос `Trust this directory?` с кнопками `Yes, trust (y)` и
`No, exit (n)`, переключаемыми мышью, `←`/`→` + `Enter` или клавишами
`y`/`n`/`Esc`. `Yes` сохраняет каталог (и его подкаталоги) в
`trusted_directories` внутри `config.json`, `No` закрывает приложение.
В `--plain`/`--print` этот запрос не показывается.

Перейдите в чат командой `/chat` (или из палитры `/`). Введите текст и
нажмите `Enter`; `Shift+Enter` добавляет перенос строки (`Ctrl+J` —
fallback; при старте включается kitty keyboard protocol либо xterm
modifyOtherKeys=2). `Esc` останавливает текущий ответ и дочерний bash,
`Ctrl+L` очищает историю, `PgUp`/`PgDn` прокручивают переписку,
`↑`/`↓` листают историю отправленных сообщений, а `←`/`→`, `Home`/`End`,
`Ctrl+W` и `Ctrl+U`/`Ctrl+K` редактируют строку. `Ctrl+Q` закрывает
приложение. Мышь: левый драг выделяет и копирует через OSC 52 с
fallback на `xclip`/`wl-copy`/`pbcopy`, двойной/тройной клик выбирает
слово/строку, колесо скроллит; `Ctrl+C` копирует выделение или
останавливает ответ, `Ctrl+Shift+C` копирует всегда. Клик по `▸`/`▾`
разворачивает и сворачивает `thinking`, вызов инструмента и его результат;
клик по строке палитры выполняет команду; кнопки диалога разрешения
(`Allow`/`Deny`/`Always allow`/`Always deny`/`Stop`) нажимаются мышью,
а `←`/`→` + `Enter` переключают и подтверждают их с клавиатуры. Клик по
режиму в футере циклически его меняет, клик по подключению справа
открывает экран `/connections`. В `--plain` мышь не перехватывается. В
статус-строке виден ID сессии.

`Shift+Tab` переключает встроенные режимы: `auto mode on` (обычный чат),
`write mode on`, `plan mode on` и `council mode` (открывает экран
Council). Режим отображается в нижней строке. В `auto mode` чтение,
`edit_file` и обычные shell-команды выполняются без вопросов,
подтверждение запрашивается только для разрушительных shell-команд
(`rm`, `rmdir`, `unlink`, `git reset --hard`, `find -delete` и т.п.).
`write mode` разрешает чтение и `edit_file`, но не `bash` (вызов `bash`
отклоняется как недоступный в этом режиме). `plan mode` оставляет только
read-only инструменты. Агент умеет `read_file`, `edit_file`, `glob`,
`grep`, `bash`, `todo_write`; действуют правила allow/deny с
запоминанием правил (`/permissions`). В `/connections` клик по карточке выбирает
подключение, повторный клик по выбранной карточке активирует его; клик по
модели делает её моделью по умолчанию; поля формы фокусируются кликом, а
кнопки подтверждения удаления нажимаются мышью. В транскрипте видны сообщения пользователя
(`❯`), thinking-блок (сворачивается в `thinking · N tok`, клик по стрелке
раскрывает текст), сворачиваемые вызовы инструментов (`⚙`) и их
результаты (`↳`) и ответы (`⏺`) с метриками `t/s · thought <сек>`.
Вывод команд показывается отдельным блоком, а markdown в ответах
поддерживает заголовки, списки, цитаты, inline-код и code blocks. Ошибки
инструментов (`is_error`) корректно кодируются для OpenAI Chat/Responses
(как `Error: …`) и Anthropic (`is_error`), поэтому отказ в разрешении не
ломает следующий запрос.

Наберите `/`, чтобы открыть палитру команд из единого реестра
(`↑`/`↓` — выбор, `Tab` — дополнение, `Enter` — запуск, `Esc` — закрыть):
`/help`, `/init`, `/memory`, `/plan`, `/arena`, `/arena-view`, `/roles`,
`/diff`, `/permissions`, `/model`, `/agents`, `/todo`, `/context`,
`/compact`, `/cost`, `/sessions`, `/resume`, `/rewind`, `/fork`,
`/export`, `/clear`, `/hooks`, `/config`, `/status`, `/doctor`, `/chat`,
`/connections`, `/exit`. `/council` — алиас `/arena`. Сессии пишутся
append-only JSONL в `<storage>/sessions/` после каждого события; `/cost`
показывает токены и деньги по моделям/ролям, `/rewind` откатывает код,
диалог или оба по снимку хода. `/fork` создаёт копию сессии для запуска
в новом процессе (`--resume <id>`), оставляя текущую. `/sessions` и
`/resume` без аргументов открывают интерактивный выбор сессии в стиле
Codex CLI: поиск вводом текста, список с заголовком, временем,
каталогом, моделью и числом ходов, панель предпросмотра, `↑`/`↓`,
`Enter` для возобновления, `Esc` для возврата (при активном поиске
первый `Esc` очищает запрос). Клик по строке выбирает сессию, повторный
клик по выбранной возобновляет её; `accordcode resume` или
`accordcode --resume` без ID открывает этот экран при запуске. `/model`
без аргументов открывает поисковый выбор модели в стиле OpenCode:
модели сгруппированы по подключениям, ввод текста фильтрует по названию
модели или провайдера, `↑`/`↓` выбирают, `Enter` применяет, `Esc`
закрывает; выбор модели из другого подключения переключает подключение
и модель, сохраняя текущую сессию. Контекст предупреждает на 80% и 95%,
затем автоматически компактится с сохранением последних ходов и
todo-листа.

## Council

Команда `/council` или `/arena` (а также режим `council mode` по
`Shift+Tab`) открывает Council. Введите задачу в строку ввода и нажмите
`Enter` (фокус сохраняется во время стриминга); либо
`/arena "<task>" [--budget <tokens|$>] [--no-review]`. Фазы: Planner
(JSON: steps/files_to_touch/risks) → Critic (APPROVE/REVISE с severity
blocking|nit) → один раунд правок → Implementer (реально правит файлы
через `read_file`/`edit_file`/`glob`/`grep`/`bash`/`todo_write`) →
Reviewer (видит дифф, только blocking) → один раунд фиксов. Каждая фаза
стримится в UI и пишется в JSONL сессии (`council_phase`). `Esc`
прерывает весь прогон, `Ctrl+Esc` — только текущую фазу; при
исчерпании бюджета печатается отчёт по ролям. `/roles` показывает и
меняет роли/модели/температуры, `/arena-view` — две панели с живыми
репликами. Старый multi-model Council (`terminal_council`) больше не
используется TUI; исторические council-sessions остаются на диске.

## Режим без TUI и CLI подключений

`accordcode --plain` (или запуск с перенаправленным stdin/stdout)
открывает построчный режим с теми же командами и агентным циклом без
перехвата мыши; `--print "<prompt>"` печатает ответ в stdout, `--arena`,
`--plan`, `--resume`, `--continue`, `--cwd`, `--model`, `--budget` также
поддерживаются.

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
- Нормализованный путь поддерживает все три профиля
  (`Default`/`ClaudeCode`/`Codex`/`OpenCode`) на всех трёх протоколах;
  профиль реально меняет HTTP-заголовки (UA/originator/version/x-app/
  anthropic-version), плюс произвольные заголовки из профиля.
  `ClaudeCode` также используется для нативного Claude.
- Агент и Council исполняют инструменты и изменяют файлы проекта;
  `--plain`/`--print` работают без интерактивного подтверждения прав и
  без запроса доверия к каталогу (deny-правила всё равно применяются).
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
