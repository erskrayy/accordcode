# Совместимость клиентских профилей

## Нормализованный API

| Сохранённый профиль | Anthropic Messages | OpenAI Chat Completions | OpenAI Responses |
| --- | --- | --- | --- |
| Default | Да | Да | Да |
| Claude Code | Да | Да | Да |
| Codex | Да | Да | Да |
| OpenCode | Да | Да | Да |

`ClientAdapters::supports` описывает кодировщики AccordCode. Все 12 сочетаний используют выбранный API-протокол и ключ подключения. AccordCode указывает собственный User-Agent по умолчанию. Сохранённые пользовательские заголовки продолжают применяться. Профиль не запускает внешнюю программу и не подтверждает наличие подписки. Поддержка конкретной модели зависит от сервера.

## Установленные клиенты

| Режим | Интерфейс | Авторизация |
| --- | --- | --- |
| `providers --stdio`, `codex` | Codex app-server через stdio | Собственный вход или API-ключ в Codex |
| `providers --stdio`, `claude` | Claude Code в режиме stream-json | Собственный вход или API-конфигурация Claude Code |
| `providers --stdio`, `opencode` | OpenCode ACP v1 | Провайдеры, настроенные в OpenCode |
| `accordcode claude` | Интерактивный Claude Code через LocalGateway | Подключение AccordCode, только Default/ClaudeCode с Anthropic Messages |

Для [закрытого протокола desktop](native-providers.md) проверены имитаторы процессов и локальные SSE-ответы с фиктивными ключами. Клиент управляет своими правами, авторизацией и сессиями. Доступность аккаунта, лимиты и тарифы остаются неизвестными. Council продолжает работать через API.

## Результаты прежних проверок клиентов

В предыдущих проверках с локальным сервером использовались Claude Code 2.1.346, Codex CLI 0.179.0 и OpenCode v2.6.4. Эти результаты относятся к конкретным операциям с API. Новые адаптеры stdio на этих версиях не проверялись.

- Default использует существующие кодировщики и декодеры. Запрос на Messages содержит `anthropic-version: 2023-06-01`, transport добавляет `x-api-key`. OpenAI использует bearer API key. Сценарии отправляют запросы в loopback с фиктивными ключами и возвращают обезличенные SSE из `tests/fixtures/protocols/`.
- Claude Code отправляет Messages и count_tokens. Gateway передаёт нативное JSON, semantic/beta headers и SSE, включая завершение `message_stop`. Сценарий с двумя подключениями использует `tests/fixtures/native-message.json` и проверяет сохранность тела, заголовков, событий и независимость ключей для Default и Claude Code. Границы предыдущего probe описаны в [интеграции Claude](claude-integration.md). [Руководство Claude Code по шлюзам](https://code.claude.com/docs/en/llm-gateway)
- Codex CLI 0.179.0 с отдельным `CODEX_HOME` и API-key provider (`wire_api = "responses"`, loopback `base_url`, `env_key`, фиктивный ключ) отправил POST `/responses` с `Authorization: Bearer`, `stream: true`, `store: false` и tools; mock вернул Responses SSE с текстом и usage, CLI вывел текст mock и tokens used. Попытка `wire_api = "chat"` отклонена загрузкой конфигурации до HTTP-запроса; Messages профиль не использует. Проверены базовый текстовый поток и usage; thinking/reasoning, tool-loop и остальные функции Codex не проверялись. [Конфигурация Codex](https://learn.chatgpt.com/docs/config-file/config-reference), [события Responses](https://developers.openai.com/api/docs/guides/streaming-responses)
- OpenCode v2.6.4 с отдельными XDG-каталогами и фиктивными ключами проверен на loopback mock через три package: `anthropic-compatible` (POST `/messages`, `x-api-key`, `anthropic-version: 2023-06-01`), `openai-compatible` (POST `/chat/completions`, `Authorization: Bearer`, `stream_options.include_usage`) и `openai-compatible/responses` (POST `/responses`, `Authorization: Bearer`, `store: false`). Все три приняли SSE с текстом и usage и вывели ответ mock. Проверены базовый текстовый обмен и usage; tools/thinking/cache и другие возможности OpenCode не проверялись. [Провайдеры OpenCode](https://opencode.ai/docs/providers/)

Ручная приёмка нативных панелей `/accord-connections` и `/accord-council` выполнена на Linux в Claude Code 2.1.346 с Rust 1.99.1, изолированным GNOME Keyring, фиктивными ключами и loopback mock; отдельно проверены `rekey`, удаление через панель, блокировка/разблокировка временного keyring, ошибки vault/D-Bus и `pending_cleanup`/`retry-cleanup`. Проверки workspace на Rust 1.89.0 (fmt, clippy, тесты) прошли. Остаются непроверенными реальные ключи и live API, пользовательский/зашифрованный keyring, зашифрованный экспорт ключей, другие ОС, полные возможности клиентов вне нормализованного контракта. Метаданные backup/restore реализованы отдельно.
