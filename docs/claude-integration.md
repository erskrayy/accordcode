# Граница интеграции Claude

Основание — зафиксированный в CONTEXT результат задачи 00; в 01 повторного исследования и запуска Claude нет. Основной путь: отдельно установленный неизменённый интерактивный Claude Code + собственный JS/TS mod + Rust sidecar/gateway. В 00 проверена версия 2.1.346; обещания о других версиях нет.

- Native command.register/command.run и ui.open/Pane/Box/Text/Button открывают собственные панели внутри настоящего клиента.
- process.open/send/read/close обеспечивает pipes к внешнему процессу; в 00 проверен cat, а не Rust sidecar.
- Sensitive userConfig через /plugin configure и /reload-plugins передаёт отдельные значения в register options; обычный Input для ключей не подходит.
- Кнопка вызывает prompt.fill с mode=append; пользователь читает черновик и нажимает родной Enter. Автоматическая отправка и обход permissions не нужны.
- Локальный mock подтвердил SSE/Write с разовым разрешением и отказом, передачу CLAUDE.md/skill, SessionStart/UserPromptSubmit/PreToolUse/PostToolUse при загруженном mod. Это не совместимость настоящих провайдеров.
- Штатные settings sources, CLAUDE.md/skills/hooks, permissions и встроенные методы входа сохраняются; не применять адаптер форка, отключающий их.

ANTHROPIC_BASE_URL выбирает gateway при старте. В 04 приняты native Anthropic body/SSE/tools и mock error/disconnect/cancel. Горячая смена backend и native→OpenAI не реализованы. Gateway сохраняет body побайтово и semantic headers; NormalizedRequest не заменяет исходный протокол клиента.

До реальных ключей обязателен барьер задачи 02: в предыдущем Linux probe native credentials были plaintext 0600, raw PTY содержал суффикс фиктивного значения. Поэтому ключи вводятся через CLI со скрытым вводом и сохраняются через SecretToolStore, а не через нативное поле userConfig; безопасность реальных ключей и пользовательского keyring не доказана; метаданные backup/restore не заменяют зашифрованный экспорт ключей. Никакого объявления vault на основании sensitive UI.

Только личное локальное использование, без отдельного соглашения Anthropic. В 00 разделены факты/интерпретации: локальный LICENSE отсылает к [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance); пункт о неизменённом binary/auth описывает предоставление клиента в products/services. Сохранённый Commercial D.4 и региональный Consumer EEA/Switzerland §3/§9/§10 не доказывают разрешение любого backend; свежесть и персональная применимость договоров не установлены. Это ограничение доказательств, не автоматический запрет личных mods.

Политика проекта: не копировать/патчить/декомпилировать закрытые файлы и не распространять клиент. Публичные примеры/generated types не включаются в текущий Git; общего лицензионного запрета любого их использования этим не заявляется.

В 04 отдельно установленный клиент запускался только с временным CLAUDE_CONFIG_DIR, DISABLE_AUTOUPDATER=1 и CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1; установка/глобальные конфиги и исходный форк не менялись.

## Локальный gateway 04

`accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]` запускает настоящий `claude` из PATH в текущем проекте. Требуется сохранённое Anthropic Messages подключение с ручными моделями. LocalGateway слушает 127.0.0.1:0 с отдельным случайным process token; upstream/key только из ConnectionId/lease. По умолчанию используются штатные config sources, память, hooks, skills, permissions и родные инструменты. Native input/output наследуются напрямую; TUI не копируется. Для изолированных проверок библиотека ProcessOptions.config_dir задаёт временный каталог.

Процесс получает ANTHROPIC_BASE_URL/ANTHROPIC_AUTH_TOKEN и временный --settings файл dir0700/file0600 только с routing env. Нужен потому, что settings env перекрывает shell. Файл содержит только недолговечный loopback token, не upstream key; удаляется при выходе/ошибке/drop. Старые конфиги не переписываются. Managed settings могут иметь более высокий приоритет, их не обходить. Процессные aliases указывают на первый model_ids; --model разрешает выбрать другой настроенный. Дополнительные --settings/--setting-sources отклоняются.

Native→Anthropic body/SSE сохраняются, включая system blocks, cache_control, schemas, tool_result.is_error/content arrays, thinking/signatures/неизвестные поля и anthropic beta headers. HTTP hop/auth/cookie/forwarding headers исключаются. Только `/v1/messages` и `/v1/messages/count_tokens`, query beta=true; всё остальное отклоняется. Native→OpenAI Chat/Responses — явный Unsupported, полной совместимости нет. Клиентские профили 05 реализованы в gateway: native Claude принимает Default/ClaudeCode на Anthropic Messages, нормализованный путь — Default на всех трёх протоколах, ClaudeCode на Anthropic Messages, Codex на OpenAI Responses и OpenCode на всех трёх (общие кодировщики, без эмуляции клиентов). Матрица и проверенные версии клиентов — в [compatibility.md](compatibility.md).

Mock принял два ConnectionId/ключа без смешения, request/response bytes, 401/429/503/redirect, неизвестные ID/маршруты, SSE EOF/timeout, disconnect до/после headers, leases/shutdown. Процессная группа получает TERM/KILL с wait при cancel/SIGTERM/SIGHUP; SIGINT остаётся native отменой. Controlling tty/termios восстанавливаются. Detached setsid descendants, SIGKILL родителя и Ctrl-Z job control не покрыты.

## Изолированные проверки

Выполнено без реальных ключей/сети провайдера:

```sh
cargo test -p accordcode-gateway -p accordcode-claude-bridge --locked --offline --quiet
cargo test -p accordcode-claude-bridge --test lifecycle installed_claude_uses_gateway_native_read_instructions_skills_and_hooks --locked --offline -- --ignored --exact --nocapture
```

Второй opt-in запускает отдельно установленный `claude из PATH`, fake SecretStore, loopback mock и временные project/config. Успешно проверены native Read, наличие штатных Read/Write schemas, CLAUDE.md, skill и SessionStart/UserPromptSubmit/PreToolUse/PostToolUse hooks. Permissions bypass/отключение native tools не применялись. Он не доказывает весь интерактивный TUI или live-провайдер.

Отдельный ignored `inherited_terminal_foreground_and_attributes_are_restored` требует controlling TTY; проверен через стандартный `script -q -e -c '<собранный lifecycle test binary> --exact inherited_terminal_foreground_and_attributes_are_restored --ignored --nocapture' /dev/null`. В обычном tool stdin без TTY assert ожидаемо не проходит; это не live проверка Claude.

Opt-in live smoke не запускался: реальные ключи и live API не использовались. Запускать его только после отдельного явного разрешения пользователя: выбрать сохранённый Anthropic Messages ConnectionId/model и запустить CLI в отдельном проекте; проверить одну текстовую реплику, native чтение dummy файла с обычными permissions, отмену и выход. Не передавать ключ в argv/чат и не менять глобальные настройки. Native backend обязан поддерживать запрашиваемые beta/tool/thinking возможности; 501 для других API является ожидаемым пределом. Приёмка OS vault с фиктивными секретами и безопасного ввода описана ниже; она не заменяет проверку с реальными ключами.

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
нерешённым из-за поведения, зафиксированного в задаче 00.

Обе панели (`/accord-connections` и `/accord-council`) проверены в
настоящем Claude Code 2.1.346 под Linux с Rust 1.99.1, отдельным
D-Bus, временным GNOME Keyring, фиктивными ключами `fixture-a`/`fixture-b`
и loopback HTTP mock. Реальные ключи и live API не использовались.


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
настройки.

Сценарий выполнен. В нативной панели проверены список из двух подключений,
выбор и `Check connection`, `Edit` с переименованием без потери ключа,
смена профиля Default→Claude Code→Codex→Default (для Codex панель
сообщает о несовместимости до HTTP-запроса), изменение порядка моделей
и выбор второго подключения. После перезапуска `accordcode claude
<storage>` без явного ID панель показывает второе подключение активным,
Claude использует его профиль Claude Code и модель `model-b-2`, а mock
получает запрос с ключом `fixture-b` по пути `/b/...`. Пока Claude
запущен, `accordcode connections` сообщает о занятой блокировке
хранилища; после выхода временный каталог сессии удаляется. Tab-фокус
начинается с первого элемента панели, мышь работает, Esc закрывает
панель, состояние сохраняется при повторном открытии. Добавление,
изменение профиля и удаление тестовых подключений выполнялись через CLI
со скрытым вводом ключа из `/dev/tty` после выхода из Claude.

Аудит OS vault: после добавления двух подключений
`secret-tool search --all application accordcode` показывал две записи
`AccordCode API key` с фиктивными секретами, а в `connections.json`
хранились только 32-символьные ссылки без ключей. После удаления
подключений поиск в keyring пуст, `connections.json` содержит только
`version`, пустые `connections`/`pending_cleanup`; права каталога 0700,
файлов metadata и сессий Council — 0600. Проверялся временный GNOME
Keyring в отдельном D-Bus; его файлы имели бинарный формат и не
содержали открытых фиктивных значений. Пользовательский/зашифрованный
keyring и зашифрованный экспорт ключей не проверялись; метаданные backup/restore проверены на fake secrets; сбои временного keyring проверены
ниже. Автономный TUI-сценарий с фиктивными ключами и loopback mock
пройден отдельно.

Дополнительная приёмка в том же изолированном окружении: `accordcode
connections <storage> rekey <id>` через скрытый ввод `/dev/tty` заменил
ключ и ссылку; новый ключ прошёл Check, старая ссылка отсутствует,
metadata не содержит открытого ключа. В `/accord-connections` удаление
неактивного подключения с подтверждением показало `Connection deleted`
и оставило только активное подключение; удаление активного отклонено с
`Close Claude before deleting its connection`, metadata и ключ остались
на месте. При заблокированной login collection (`Locked=(<true>,)`)
`check` завершился с `Secure secret store is unavailable`, `add` — с
`Secure store unavailable or key write failed; connection unchanged;
inspect cleanup_pending`, `rekey` также завершился ошибкой без изменения
metadata. Удаление при заблокированном keyring удалило metadata,
записало старую ссылку в `pending_cleanup` и вернуло `Connection
deleted; secure-store cleanup remains pending; retry_cleanup is
required`; `list` показал `Secret cleanup pending. Run retry-cleanup.`,
`retry-cleanup` при блокировке не прошёл, а после разблокировки вернул
`Secret cleanup complete`, очистил журнал и удалил старый ключ. При
недоступном D-Bus (`unix:path=...`) `check` завершился ошибкой, а
`list` продолжил работать.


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

Сценарий выполнен в том же изолированном окружении. Tab начинает фокус
с первого элемента панели, поле ввода не инвертируется, мышь работает,
Esc закрывает панель, состояние сохраняется при повторном открытии. Для
двух Anthropic-подключений (Default и Claude Code) с двумя раундами
Refresh показывал промежуточные дельты `Mock reply[model-a-1]` и
`Mock reply[model-b-2]`, смену раундов, статусы участников и итог.
При ошибке 400 для `model-b-2` панель показала ошибку участника и
Resume; после снятия сбоя Resume не запросил повторно уже завершённый
ответ `model-a-1` (по журналу mock). Stop во время задержки mock
перевёл статус в stopped; Resume завершил обсуждение, в журнале видны
разрывы и новые запросы. Load full transcript по ID предыдущего
обсуждения загрузил checkpoint (2 раунда, 84 токена). Pass to execution
при существующем черновике `DRAFT_CLICK_TEST` сохранил его и добавил
Original task, Council summary, Council discussion ID и Handoff ID без
полного transcript; в JSON сессии handoff стал confirmed. После выхода
и повторного запуска без явного ID Claude использовал активное
подключение Claude Code, а восстановление того же обсуждения показало
«Draft insertion confirmed» без кнопки Pass; поле ввода осталось пустым,
повторной вставки не произошло. Штатный диалог permissions на Read для
фиктивного файла проверен с отказом и разрешением: при разрешении Claude
прочитал `READ_DUMMY_SECRET_CONTENT_7f3a`, что подтверждено журналом и
transcript; обычный чат и отправленный черновик прошли через mock.

Пределы приёмки: использованы только фиктивные ключи, loopback mock и
временный GNOME Keyring (включая блокировку/разблокировку и сбои
vault/D-Bus); реальные ключи и live API, пользовательский/зашифрованный
keyring, зашифрованный экспорт ключей, другие ОС и полные возможности установленных Codex
CLI 0.179.0 и OpenCode v2.6.4 вне нормализованного контракта не
проверялись. Проверки workspace на Rust 1.89.0 прошли. Codex CLI
0.179.0 и OpenCode v2.6.4 отдельно проверены на loopback mock с
фиктивными ключами и базовым текстовым SSE с usage (Codex — Responses;
OpenCode — все три протокола); совместимость с реальными
beta/tool/thinking требованиями провайдеров не доказана. Автономный
Council (разные профили Default/Claude Code, смешанные протоколы,
handoff и перезапуск) покрыт тестом
`crates/claude-bridge/tests/council_session.rs` и smoke-сценарием TUI с
loopback mock.
