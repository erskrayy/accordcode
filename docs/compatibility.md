# Совместимость клиентских профилей

Версия реализации профилей AccordCode — 1. Нативная проверка относится к Claude Code 2.1.346. Для Codex и OpenCode подтверждённой версии клиента пока нет.

| Профиль | Anthropic Messages | OpenAI Chat Completions | OpenAI Responses |
| --- | --- | --- | --- |
| Default | supported — нормализованный API и нативный Claude | supported — нормализованный API | supported — нормализованный API |
| Claude Code | supported — нативный Claude через LocalGateway и нормализованный API (тот же кодировщик Messages) | unsupported — требуется преобразование native Messages | unsupported — требуется преобразование native Messages |
| Codex | unsupported — формат Codex provider не предусматривает Messages | unsupported — документированная настройка Codex использует Responses | unverified — API-key provider документирован, нужна проверка установленным клиентом |
| OpenCode | unverified — документирован Anthropic provider | unverified — документирован OpenAI-compatible Chat provider | unverified — документирован OpenAI-compatible Responses provider |

`ClientAdapters::supports` относится только к нормализованным запросам. Сейчас он разрешает Default на всех трёх протоколах и ClaudeCode на Anthropic Messages (тот же кодировщик, без эмуляции Claude Code). Claude Code использует отдельный нативный маршрут с проверкой пары при запуске процесса и при каждом запросе; native Claude принимает Default/ClaudeCode на Anthropic Messages. Пары `unverified` и неподдерживаемые комбинации возвращают `Unsupported` при исполнении. Выбор профиля хранится в конкретном подключении: standalone TUI/CLI и `/accord-connections` сохраняют и показывают его. Обычный API-чат и Council принимают Default на всех трёх протоколах и ClaudeCode на Anthropic Messages; Codex/OpenCode не принимаются. Поэтому Council с двумя разными профилями Default и ClaudeCode выполним; смешанные API-протоколы проверены под Default.

- Default использует существующие кодировщики и декодеры. Запрос на Messages содержит `anthropic-version: 2023-06-01`, transport добавляет `x-api-key`. OpenAI использует bearer API key. Сценарии отправляют запросы в loopback с фиктивными ключами и возвращают обезличенные SSE из `tests/fixtures/protocols/`.
- Claude Code отправляет Messages и count_tokens. Gateway передаёт нативное JSON, semantic/beta headers и SSE, включая завершение `message_stop`. Сценарий с двумя подключениями использует `tests/fixtures/native-message.json` и проверяет сохранность тела, заголовков, событий и независимость ключей для Default и Claude Code. Границы предыдущего probe описаны в [интеграции Claude](claude-integration.md). [Руководство Claude Code по шлюзам](https://code.claude.com/docs/en/llm-gateway)
- Публичный Codex provider использует `wire_api = "responses"`, `base_url` и `env_key` для HTTP с bearer credential. Для Responses API документированы дельты `response.output_text.delta` и завершение `response.completed`. Успешная обработка этих событий в Default не подтверждает весь клиентский обмен Codex. [Конфигурация Codex](https://learn.chatgpt.com/docs/config-file/config-reference), [события Responses](https://developers.openai.com/api/docs/guides/streaming-responses)
- В OpenCode пакет провайдера определяет wire-формат, а конфигурация может задавать URL и заголовки. В AccordCode пока нет запуска OpenCode и проверки его последовательностей запросов для этих пакетов. [Провайдеры OpenCode](https://opencode.ai/docs/providers/)

В API-only MVP поддерживаются подключения с API key. Сервисы, которым нужен OAuth, подписанный клиент или недоступный credential, имеют статус `unsupported`. AccordCode не добавляет заголовки, выдающие его за сторонний клиент.

Ручная приёмка нативных панелей `/accord-connections` и `/accord-council` выполнена на Linux в Claude Code 2.1.346 с Rust 1.99.1, изолированным GNOME Keyring, фиктивными ключами и loopback mock. Ограничения: реальные ключи и live API, заблокированный/пользовательский keyring и шифрование at rest, Rust 1.89, другие ОС и установленные клиенты Codex/OpenCode не проверялись.
