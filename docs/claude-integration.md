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

`accordcode claude <storage-directory> <connection-id> [-- <Claude arguments>]` запускает настоящий `claude` из PATH в текущем проекте. Требуется сохранённое Anthropic Messages подключение с ручными моделями. LocalGateway слушает 127.0.0.1:0 с отдельным случайным process token; upstream/key только из ConnectionId/lease. По умолчанию используются штатные config sources, память, hooks, skills, permissions и родные инструменты. Native input/output наследуются напрямую; TUI не копируется. Для изолированных проверок библиотека ProcessOptions.config_dir задаёт временный каталог.

Процесс получает ANTHROPIC_BASE_URL/ANTHROPIC_AUTH_TOKEN и временный --settings файл dir0700/file0600 только с routing env. Нужен потому, что settings env перекрывает shell. Файл содержит только недолговечный loopback token, не upstream key; удаляется при выходе/ошибке/drop. Старые конфиги не переписываются. Managed settings могут иметь более высокий приоритет, их не обходить. Процессные aliases указывают на первый model_ids; --model разрешает выбрать другой настроенный. Дополнительные --settings/--setting-sources отклоняются.

Native→Anthropic body/SSE сохраняются, включая system blocks, cache_control, schemas, tool_result.is_error/content arrays, thinking/signatures/неизвестные поля и anthropic beta headers. HTTP hop/auth/cookie/forwarding headers исключаются. Только `/v1/messages` и `/v1/messages/count_tokens`, query beta=true; всё остальное отклоняется. Native→OpenAI Chat/Responses — явный Unsupported, полной совместимости нет. Клиентские профили 05 не реализованы.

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
