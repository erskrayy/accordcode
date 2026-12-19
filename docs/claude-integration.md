# Граница интеграции Claude

Основание — зафиксированный в CONTEXT результат задачи 00; в 01 повторного исследования и запуска Claude нет. Основной путь: отдельно установленный неизменённый интерактивный Claude Code + собственный JS/TS mod + Rust sidecar/gateway. В 00 проверена версия 2.1.346; обещания о других версиях нет.

- Native command.register/command.run и ui.open/Pane/Box/Text/Button открывают собственные панели внутри настоящего клиента.
- process.open/send/read/close обеспечивает pipes к внешнему процессу; в 00 проверен cat, а не Rust sidecar.
- Sensitive userConfig через /plugin configure и /reload-plugins передаёт отдельные значения в register options; обычный Input для ключей не подходит.
- Кнопка вызывает prompt.fill с mode=append; пользователь читает черновик и нажимает родной Enter. Автоматическая отправка и обход permissions не нужны.
- Локальный mock подтвердил SSE/Write с разовым разрешением и отказом, передачу CLAUDE.md/skill, SessionStart/UserPromptSubmit/PreToolUse/PostToolUse при загруженном mod. Это не совместимость настоящих провайдеров.
- Штатные settings sources, CLAUDE.md/skills/hooks, permissions и встроенные методы входа сохраняются; не применять адаптер форка, отключающий их.

ANTHROPIC_BASE_URL выбирает gateway при старте. В 04 приняты native Anthropic body/SSE/tools и mock error/disconnect/cancel. Горячая смена backend и native→OpenAI не реализованы. Gateway сохраняет body побайтово и semantic headers; NormalizedRequest не заменяет исходный протокол клиента.

До реальных ключей обязателен барьер задачи 02: в предыдущем Linux probe native credentials были plaintext 0600, raw PTY содержал суффикс фиктивного значения. Безопасность ввода/хранения/смены/удаления/backups не доказана. Никакого объявления vault на основании sensitive UI.

Только личное локальное использование, без отдельного соглашения Anthropic. В 00 разделены факты/интерпретации: локальный LICENSE отсылает к [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance); пункт о неизменённом binary/auth описывает предоставление клиента в products/services. Сохранённый Commercial D.4 и региональный Consumer EEA/Switzerland §3/§9/§10 не доказывают разрешение любого backend; свежесть и персональная применимость договоров не установлены. Это ограничение доказательств, не автоматический запрет личных mods.

Политика проекта: не копировать/патчить/декомпилировать закрытые файлы и не распространять клиент. Публичные примеры/generated types не включаются в текущий Git; общего лицензионного запрета любого их использования этим не заявляется.

В 04 отдельно установленный клиент запускался только с временным CLAUDE_CONFIG_DIR, DISABLE_AUTOUPDATER=1 и CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1; установка/глобальные конфиги и исходный форк не менялись.

## Локальный gateway 04

`accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]` запускает настоящий `claude` из PATH в текущем проекте. Требуется сохранённое Anthropic Messages подключение с ручными моделями. LocalGateway слушает 127.0.0.1:0 с отдельным случайным process token; upstream/key только из ConnectionId/lease. По умолчанию используются штатные config sources, память, hooks, skills, permissions и родные инструменты. Native input/output наследуются напрямую; TUI не копируется. Для изолированных проверок библиотека ProcessOptions.config_dir задаёт временный каталог.

Процесс получает ANTHROPIC_BASE_URL/ANTHROPIC_AUTH_TOKEN и временный --settings файл dir0700/file0600 только с routing env. Нужен потому, что settings env перекрывает shell. Файл содержит только недолговечный loopback token, не upstream key; удаляется при выходе/ошибке/drop. Старые конфиги не переписываются. Managed settings могут иметь более высокий приоритет, их не обходить. Процессные aliases указывают на первый model_ids; --model разрешает выбрать другой настроенный. Дополнительные --settings/--setting-sources отклоняются.

Native→Anthropic body/SSE сохраняются, включая system blocks, cache_control, schemas, tool_result.is_error/content arrays, thinking/signatures/неизвестные поля и anthropic beta headers. HTTP hop/auth/cookie/forwarding headers исключаются. Только `/v1/messages` и `/v1/messages/count_tokens`, query beta=true; всё остальное отклоняется. Native→OpenAI Chat/Responses — явный Unsupported, полной совместимости нет. Клиентские профили 05 реализованы в gateway: native Claude принимает Default/ClaudeCode на Anthropic Messages, нормализованный путь — Default на всех трёх протоколах и ClaudeCode на Anthropic Messages (тот же кодировщик, без эмуляции).

Mock принял два ConnectionId/ключа без смешения, request/response bytes, 401/429/503/redirect, неизвестные ID/маршруты, SSE EOF/timeout, disconnect до/после headers, leases/shutdown. Процессная группа получает TERM/KILL с wait при cancel/SIGTERM/SIGHUP; SIGINT остаётся native отменой. Controlling tty/termios восстанавливаются. Detached setsid descendants, SIGKILL родителя и Ctrl-Z job control не покрыты.

## Изолированные проверки

Выполнено без реальных ключей/сети провайдера:

```sh
cargo test -p accordcode-gateway -p accordcode-claude-bridge --locked --offline --quiet
cargo test -p accordcode-claude-bridge --test lifecycle installed_claude_uses_gateway_native_read_instructions_skills_and_hooks --locked --offline -- --ignored --exact --nocapture
```

Второй opt-in запускает отдельно установленный `claude из PATH`, fake SecretStore, loopback mock и временные project/config. Успешно проверены native Read, наличие штатных Read/Write schemas, CLAUDE.md, skill и SessionStart/UserPromptSubmit/PreToolUse/PostToolUse hooks. Permissions bypass/отключение native tools не применялись. Он не доказывает весь интерактивный TUI или live-провайдер.

Отдельный ignored `inherited_terminal_foreground_and_attributes_are_restored` требует controlling TTY; проверен через стандартный `script -q -e -c '<собранный lifecycle test binary> --exact inherited_terminal_foreground_and_attributes_are_restored --ignored --nocapture' /dev/null`. В обычном tool stdin без TTY assert ожидаемо не проходит; это не live проверка Claude.

Opt-in live smoke пока **не запускать**: сначала отдельная приёмка настоящего OS vault и безопасного ввода. После явного разрешения пользователя выбрать сохранённый Anthropic Messages ConnectionId/model и запустить CLI в отдельном проекте; проверить одну текстовую реплику, native чтение dummy файла с обычными permissions, отмену и выход. Не передавать ключ в argv/чат и не менять глобальные настройки. Native backend обязан поддерживать запрашиваемые beta/tool/thinking возможности; 501 для других API является ожидаемым пределом.

Официальные process gateway/settings сведения проверены через Context7: [gateway](https://code.claude.com/docs/en/llm-gateway-connect), [settings precedence](https://code.claude.com/docs/en/settings), [env precedence](https://code.claude.com/docs/en/settings-reference). Повторного широкого исследования 00 не было.

## Панель подключений

При запуске через `accordcode claude` собственный mod регистрирует
`/accord-connections`. Панель использует нативные элементы Claude Code
и даёт просмотреть подключения, изменить свойства, удалить подключение
с подтверждением, явно проверить соединение и выбрать подключение и модель.
Сохранённый выбор используется при следующем запуске без явного ID.
Порядок моделей определяет алиасы следующего запуска. Gateway сохраняет
ID, выбранный при старте, и читает сохранённые свойства для каждого
нового запроса. Для удаления подключения текущего запуска сначала
закройте Claude.

Mod передаёт только операции с метаданными через JSON Lines дочернему
процессу AccordCode. Он обращается к владельцу открытого хранилища через
Unix-сокет в каталоге сеанса с правами 0700. При обычном завершении
каталог и копия mod удаляются. Установка Claude и её глобальные настройки
не изменяются.

Создание подключения и смена ключа выполняются после выхода из Claude
через `accordcode connections <storage> add` и
`accordcode connections <storage> rekey <id>`. Ключ вводится в терминале
со скрытым эхом. Нативное поле userConfig для API-ключей остаётся
нерешённым из-за поведения, зафиксированного в задаче 00. Открытие
обеих панелей (`/accord-connections` и `/accord-council`) через
настоящий Rust RPC в Claude Code 2.1.346 проверено в PTY; полный CRUD
и потоковый сценарий внутри нативной панели не выполнялись.


### Ручной сценарий без inference

1. В изолированном окружении с тестовым OS vault создайте приватный каталог
   и настройте HTTP mock на loopback. Он должен возвращать 200 на
   `GET /v1/models` для фиктивных ключей `fixture-a` и `fixture-b`
   и 401 при других значениях `x-api-key`. Вариант с разными префиксами
   URL позволяет проверять соответствие ключа каждому подключению.
2. Дважды выполните `accordcode connections <storage> add`, укажите
   Anthropic Messages, URL mock, два ручных model ID и соответствующий
   фиктивный ключ. Убедитесь через `list`, что ID независимы и у обоих
   подключений профиль Default. Выберите первый ID через `activate <id>`.
3. Запустите `accordcode claude <storage>` с отдельным
   `CLAUDE_CONFIG_DIR` и откройте `/accord-connections`. Измените имя
   второго подключения и сохраните. Нажмите Check connection. Mock должен
   принять прежний ключ. Повторите с профилем Claude Code, затем Codex
   и обратно Default. Для Codex ожидается сообщение о несовместимости
   до HTTP-запроса.
4. Выберите вторую ручную модель и второе подключение. Перезапустите
   Claude без явного ID. Проверьте сохранённый выбор и порядок моделей
   в панели. Сообщения модели в этом сценарии не нужны.

Проверка соединения отправляет только явный GET к model-list endpoint.
Успех относится к доступу к этому endpoint. Ручные model ID управляются
отдельно, а провайдеры без этого endpoint остаются доступны для ручной
настройки. Сценарий подготовлен; полный ручной проход в нативной панели
ещё не выполнялся. Автономный TUI-сценарий с фиктивными ключами и
loopback mock пройден отдельно.


## Панель Council

`/accord-council` в запуске через AccordCode открывает настройку
двух–четырёх участников (подключение и ручная модель), ведущего и
одного–двух раундов критики. Модели используют нормализованный API с
профилем Default или Claude Code на Anthropic Messages. Лимиты на запуск
составляют 1024 токена ответа на вызов, 80 000 суммарных токенов и 180
секунд. Refresh показывает
текущую фазу, раунд, предварительный вывод и ошибки участников.

Выход из панели оставляет обсуждение работать. Stop останавливает
обсуждение, Resume повторяет незавершённые вызовы по checkpoint.
Checkpoint сохраняется в приватном хранилище. После перезапуска
обсуждение можно восстановить по ID. См. `docs/session-format.md`.

При завершении в панели доступен Load full transcript, в том числе по
ID более раннего сохранённого обсуждения. Pass to execution добавляет
исходную задачу, итог ведущего и ID в существующий черновик Claude.
Проверка черновика и отправка остаются за пользователем. Участники
Council не получают инструменты записи файлов.

### Ручная приёмка Council

Используйте временный конфиг Claude, тестовый vault, фиктивные ключи и
loopback mock. Настройте два разных подключения: например, Default и
Claude Code на Anthropic Messages или два подключения Default с разными
поддерживаемыми протоколами (Anthropic Messages и OpenAI Chat Completions).
Эмулятор должен выдавать SSE порциями с задержкой, завершать сообщения
и передавать usage. В этом сценарии каждый вызов inference направляется
в mock.

1. Выберите по модели из каждого подключения, ведущего и два раунда.
   Во время работы нажмите Refresh. Проверьте неполные дельты,
   статусы, смену раундов и итог. Закройте панель и откройте снова,
   пока mock продолжает отвечать.
2. Задайте одному подключению ошибку на один вызов. Убедитесь, что
   панель показывает ошибку участника и Resume. Уберите сбой, возобновите
   обсуждение и убедитесь по журналу mock, что завершённые ответы
   текущей стадии не запрашиваются повторно.
3. Остановите новое обсуждение во время задержки mock. Проверьте статус
   stopped, возобновите в том же запуске и дождитесь итога. Загрузите
   transcript по ID предыдущего обсуждения.
4. Введите обычный черновик в Claude. Откройте панель и нажмите Pass to
   execution. Проверьте сохранение черновика и добавление задачи, итога
   и ID без полного transcript. Закройте панель и проверьте штатный ввод
   и обычный чат через тот же mock. Для проверки permissions используйте
   лишь фиктивный файл и штатный диалог Claude.

Сценарий подготовлен; полная ручная приёмка в нативной панели не
проводилась. Автономный Council (разные профили Default/Claude Code,
смешанные протоколы, handoff и перезапуск) покрыт тестом
`crates/claude-bridge/tests/council_session.rs` и smoke-сценарием TUI с
loopback mock.
