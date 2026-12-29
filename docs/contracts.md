# Контракты AccordCode v1

Ядро включает domain, connections, gateway, claude-bridge, council, providers и CLI accordcode. Общие типы экспортирует `crates/domain/src/lib.rs`. Gateway включает ModelTransport для всех профилей на трёх протоколах и отдельный native Messages server. CouncilDriver реализован в council. Для интерактивного Claude Code есть модуль `plugin/`.

У [закрытого интерфейса провайдеров](native-providers.md) собственная версия 1. `accordcode providers --stdio` принимает один запрос через приватные каналы. Типы `Request`, `Control` и `Event` экспортирует `accordcode-providers`. Прямой API использует `NormalizedRequest`, а установленным клиентам передаются текст и параметры сессии. Схемы domain, хранилища подключений и сессий сохранены.

Rust: edition 2024, объявленный MSRV 1.89 из-за стандартного File::try_lock; локальный toolchain 1.99.1. На Rust 1.89.0 выполнены `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, clippy с `-D warnings` и `cargo test --workspace --locked --offline --quiet`; все прошли. Собственный код: `LICENSE` (All rights reserved, личное использование), все пакеты `publish = false`. Прямые зависимости: `serde =1.0.230` с derive, `serde_json =1.0.154`, `url =2.5.9`, `zeroize =1.9.2`; транзитивные версии закреплены Cargo.lock. Context7 предоставил официальные API Serde/JSON, rust-url, Zeroizing и libsecret/secret-tool; установленная man-страница secret-tool проверена локально. Используемые Rust API дополнительно проверяются компиляцией и локальными тестами.
В 03 добавлены `reqwest =0.13.5` без default features, с json/rustls, и `tokio =1.54.2` с rt/macros/time/net/io-util/sync. Официальные схемы и HTTP API проверены через Context7: anthropics/anthropic-sdk-typescript, openai/openai-openapi, seanmonstar/reqwest и Tokio; конкретные зависимости дополнительно проверены локально и компиляцией. Для версии Tokio Context7 выдал ближайшую 1.54.1; spawn_blocking также сверялся с официальным docs.rs. Для standalone TUI добавлен `ratatui =0.30.2` с crossterm_0_29 и unstable-rendered-line-info.

## Данные

Единственный формат сериализации — UTF-8 JSON через Serde. Поля snake_case; простые enum — строки snake_case, enum с данными — `{"type":"variant","data":...}`. `CONTRACT_VERSION = 1`; изменение схемы требует согласованного обновления потребителей и номера контракта при несовместимости. `ConnectionId`/`SecretRef` сериализуются строками и отклоняют при десериализации всё кроме 1–128 ASCII букв/цифр/`-`/`_`. Это ограничение ID, не числа подключений. Имена для пользователя отдельны от ID.

| Тип | Содержание/владелец |
| --- | --- |
| ConnectionProfile | id, name, base_url, protocol, client_profile (Default при отсутствии), auth, model_ids. Только метаданные, без значения ключа. |
| ApiProtocol | AnthropicMessages / OpenAiChatCompletions / OpenAiResponses; реализованы нормализованные text/function-tool запросы, не полный native wire API. |
| ClientProfile | Default / ClaudeCode / Codex / OpenCode; профиль и протокол независимы. |
| Auth | ApiKey(SecretRef), non_exhaustive. Вход OpenRouter сохраняет выданный API-ключ. Токены нативных клиентов в Auth не попадают. |
| SecretValue | Zeroizing<Vec<u8>> без Serialize/Deserialize/Clone, Debug всегда REDACTED, доступ только через expose. Очистка принадлежащего буфера при Drop — best effort; внешние копии/дампы/память ОС не покрыты. Реальные ключи по-прежнему требуют отдельной приёмки OS vault и ввода. |
| ModelRef | connection_id + model_id; validate отклоняет пустую модель. Два подключения одного провайдера остаются разными. |
| NormalizedRequest | model, optional system, messages, tools, limits(max_output_tokens, timeout_ms), optional temperature, reasoning_effort (auto по умолчанию; low/medium/high). Auto не отправляет параметры reasoning. Явные уровни разрешены адаптерами OpenAI только на официальном https://api.openai.com endpoint для o3/o3-mini/o4-mini/gpt-5/gpt-5-mini/gpt-5-nano; остальные модели, сторонние endpoint и текущий Anthropic adapter применяют Auto без неподдерживаемых параметров. Это консервативный список адаптера, а не утверждение о возможностях произвольного совместимого endpoint. Message: User/Assistant + Text/ToolUse/ToolResult. ToolDefinition содержит JSON schema. |
| StreamEvent | TextDelta, ToolStart, ToolInputDelta, ToolEnd по block_index; Usage, Finished, Error, Cancelled. Накапливать partial_json в порядке событий, разбирать итоговый tool JSON после ToolEnd. |
| CouncilSpec | 2–4 различных ModelRef, лидер из участников, 1–2 раунда критики; положительные max_output_tokens_per_call/max_total_tokens/timeout_ms. |
| CouncilEvent | Started, Member(phase/round/model/StreamEvent), RoundCompleted, PlanReady, Finished(Usage), Error, Cancelled. Proposal/Synthesis используют round=0, Critique — 1..=rounds. |

`NormalizedRequest::validate` и `CouncilSpec::validate` обязательны до любых I/O; serde сам проверяет ID, enum и структуру JSON. `connections::validate_profile` вызывается при сохранении и загрузке: непустое имя без control chars, как минимум один непустой ручной model_id, абсолютный HTTPS или loopback HTTP URL без credentials/query/fragment/whitespace/backslash. Enum протокола и профиля независимы; проверка поддерживаемых пар выполняется в gateway при исполнении. Никаких секретов в ID, metadata, prompt, argv, error.message или логах. `AccordError` содержит безопасное сообщение и ErrorKind; connections заменяет сырые ошибки backend статическими сообщениями.

`NormalizedRequest` обслуживает собственные запросы Council/поддержанные адаптации. Его нельзя использовать для потерьного преобразования родного HTTP Claude: default passthrough gateway обязан сохранять исходные body/headers, неизвестные поля и beta-параметры. Формат нормализованных запросов не объявлен полной моделью Messages API.

## Интерфейсы

Объявления: `crates/domain/src/ports.rs`. ConnectionStore/SecretStore реализованы в connections, ModelTransport — в gateway, CouncilDriver — в council. Асинхронные операции возвращают `Task` = boxed Send Future<Result<T>>, поток выдаётся через EventSink без привязки domain к runtime/HTTP-библиотеке. Sink error прекращает работу; emit вызывается последовательно. Chat буферизует tool metadata/arguments до finish_reason, сохраняя порядок дельт внутри каждого вызова.

| Интерфейс | Реализация и обязательство |
| --- | --- |
| ConnectionStore | FileConnectionStore<S>: list/get/put/delete. put валидирует metadata, сохраняет существующий SecretRef; для вставки с готовым уникальным SecretRef ключ уже должен быть в SecretStore. Для нового/замены ключа использовать create/save. delete активного ID возвращает явную ошибку. |
| SecretStore | read/write/delete по SecretRef, отсутствующий ключ → None; delete идемпотентен. SecretToolStore: только OS Secret Service через фиксированный /usr/bin/secret-tool, без plaintext fallback. Ошибки не содержат stderr/значения ключей. |
| ModelTransport | HttpModelTransport<S>::new(Arc<FileConnectionStore<S>>), S: SecretStore + 'static; stream(request, cancellation, emit). До отправки validate/проверка отмены; инструменты не исполняет. Concrete transport требует активный Tokio runtime с I/O/time; domain runtime не выбирает. |
| ClientAdapter | supports(protocol, profile), adapt(connection, request) → path/headers/JSON body. Неподдержанное → Unsupported, не незаметный Default. headers не содержат credentials: transport добавляет их после получения SecretValue. |
| CouncilDriver | run(spec, prompt, cancellation, emit); проверяет spec, запрещает инструменты участникам, соблюдает бюджет/таймаут. PlanReady — только текст, не запуск исполнения. |
| ClaudeBridge | ClaudeProcessBridge<S>::run запускает отдельно установленный настоящий клиент с LocalGateway; непустой plugin_dir передаётся --plugin-dir. Rust append_plan по-прежнему возвращает Unsupported; передача черновика Council выполняется собственным mod через native prompt.fill. |

`Cancellation` — разделяемый кооперативный флаг. Transport связывает его с прекращением HTTP I/O, ClaudeProcessBridge — с завершением child/process group и shutdown gateway. Один завершающий event на нормализованную операцию: Finished, Error или Cancelled; после него событий нет. Уже выданный Error/Cancelled сопровождается соответствующим Err результата, Finished — Ok. Usage обозначает финальные значения, не прибавляемую дельту. HttpModelTransport выдаёт terminal также при preflight ошибках; при ошибке самого sink возвращает её без повторного emit.

Mod→sidecar использует native process.open/send/read/close и JSON Lines только для metadata/control операций; запросы идут дочернему процессу `accordcode connections <storage> --rpc-socket <path>`, а владелец открытого хранилища слушает приватный Unix-сокет. API-ключи и другие секреты через этот IPC не передаются; их ввод остаётся в `/dev/tty` CLI со скрытым эхом. ClaudeProcessBridge запускает родной процесс с inherited stdin/stdout/stderr и HTTP gateway; это отдельный путь, без подмены TUI. Не включать auth значения в metadata/event DTO.

## Storage 02: операции и восстановление

`FileConnectionStore::open(directory, secrets)` принимает выделенный приватный каталог (не leaf-symlink); рекомендуемый путь проекта — `.local/connections/`, исключённый из Git. JSON `connections.json`: `version: 1`, `connections`, `pending_cleanup` (только SecretRef), необязательное `selected_connection` (ID существующего подключения). Текущий код читает прежние файлы без поля выбора. Старые бинарники с `deny_unknown_fields` отклонят файл с сохранённым выбором. Неподдержанная версия, испорченный JSON, повтор ID/SecretRef и cleanup живого ключа отклоняются без перезаписи. Каталог mode 0700, файлы mode 0600; текущий target — Linux/Unix.

`create(name, base_url, protocol, model_ids, &key)` генерирует независимые OS-random ID/SecretRef и назначает ClientProfile::Default. Одинаковые name/URL допустимы. `save(&profile, None)` сохраняет ключ; подмена ссылки без нового ключа запрещена. `save(&profile, Some(&key))` создаёт новую ссылку, сохраняя ConnectionId; возвращает SaveOutcome { profile, cleanup_pending }. Ручные модели не требуют discovery. Ключ: 1–8191 printable ASCII bytes, без whitespace/control chars; это ограничение API-key backend, не всех будущих Auth.

`selected_connection()` возвращает настройку запуска, `select_connection(id)` атомарно записывает её. Удаление выбранного подключения очищает настройку в той же записи. Явный ID в `accordcode claude` имеет приоритет. Первая ручная модель задаёт алиасы при следующем запуске. Выбор сохраняется между запусками; обрабатываемые запросы сохраняют свой snapshot.

Задачи 08 и 09 используют публичные domain DTO без изменений. Выбор подключения для будущего запуска не заменяет ConnectionId и ModelRef выполняющейся или восстанавливаемой сессии.

Метаданные сериализуются short-lived exclusive `.connections.lock`; mutex сериализует операции внутри процесса. Каждая запись — новый private temp, write + sync_all, rename поверх JSON, sync_all каталога. Ошибка до rename оставляет прежний файл; ошибка fsync каталога после rename явно сообщает, что metadata уже заменена и durability не подтверждена. Повторное открытие/`get` показывает фактически сохранённое состояние. `ConnectionLease` удерживает shared flock на `.connections-leases.lock` (global restore check) и `.connections-lease-<id>.lock` (delete check), и явно unlock при Drop; блокировки видны между экземплярами и процессами, а delete unrelated connection не блокируется. Lock-файлы открываются с platform `O_NOFOLLOW|O_NONBLOCK`, проверяются через fstat и inode до/после открытия и после acquisitions; замена lock inode отклоняется.

OS vault и JSON не имеют общей транзакции. Перед записью нового ключа атомарно сохраняется pending_cleanup новой ссылки. После записи ключа новая metadata и pending старой ссылки коммитятся одним JSON; затем устаревшие ключи удаляются. При отказе ключа прежнее подключение сохраняется, частичная запись остаётся в журнале до удаления. При падении между этапами журнал покрывает новую orphan-ссылку или старый ключ. `retry_cleanup()` идемпотентно повторяет удаление; успешное удаление подтверждается backend и лишь затем убирается запись журнала. Повторное открытие не обращается к vault автоматически; проверять `cleanup_pending()` и явно запускать восстановление.

`cleanup_pending=true` означает, что сохранение состоялось, но очистка/её durability требует внимания. `put` в таком случае возвращает явную ошибку «Connection saved». `delete` сначала убирает metadata и журналирует ключ; отказ очистки возвращает ошибку «Connection deleted; ... retry_cleanup», metadata остаётся удалённой. Err после rename не означает rollback. Потребители обязаны показывать это состояние пользователю.

Для выполняющейся задачи брать `acquire(id)` и удерживать ConnectionLease до завершения: snapshot профиля/секрета независим от последующих edits/rotation, а delete ID заблокирован до Drop всех leases, включая leases drugih экземпляров store. Lease удерживает shared flock на глобальном и per-connection lock-файлах; restore требует exclusive global lock и поэтому отклоняется при любом active lease. Нельзя заменять lease отдельным list/get во время задачи.

SecretToolStore передаёт секрет только через stdin pipe, lookup читает через stdout pipe; ключа нет в argv/env/metadata/ошибках. Чужие stderr не выводятся, буферы stdout/stderr zeroize при Drop; служебные SECRET_BACKEND/SECRET_FILE_TEST_PASSWORD удалены из окружения дочернего процесса. Helper ограничен 10 секундами ожидания. Exit1 lookup без stdout/stderr сам по себе не доказывает отсутствие: дополнительно `/usr/bin/gdbus` вызывает SearchItems по namespace/reference; только пустые unlocked и locked подтверждают None. При наличии locked/unreadable item возвращается Storage. После clear тот же metadata-запрос подтверждает отсутствие в обеих группах; неоднозначный ответ/ошибка оставляют cleanup pending.

Подтверждены установленные secret-tool/gdbus и владелец D-Bus org.freedesktop.secrets; локальный smoke с фиктивными ключами через настоящий SecretToolStore прошёл запись, чтение, rekey и удаление (включая восстановление отсутствия после clear). В изолированном временном GNOME Keyring проверены блокировка/разблокировка login collection, ошибки check/add/rekey при заблокированном хранилище и недоступном D-Bus, metadata-only list, журналирование pending_cleanup после удаления при заблокированном сервисе и успешный retry_cleanup после разблокировки; файлы временного keyring не содержали открытых фиктивных значений. Пользовательский/зашифрованный keyring, его конфигурация, зашифрованный экспорт ключей и реальные ключи не принимались. `FileConnectionStore::backup(path)` записывает атомарный приватный JSON mode 0600 только с метаданными, `SecretRef` и необязательным selected connection; значений ключей из SecretStore в нём нет. Backup отклоняется при непустом `pending_cleanup`, любые custom headers, symlink-компонентах paths и FIFO source/parent (O_NONBLOCK + fstat) и не перезаписывает существующий файл. `restore(path)` открывает источник без следования final symlink, проверяет права, inode и все path-компоненты, JSON, версию и references; он принимает только пустое целевое хранилище без pending cleanup и active leases (включая leases других экземпляров). Restore не читает и не создаёт секреты; после него `acquire` сообщает об отсутствующем ключе, а `rekey` создаёт новую ссылку. CLI сохраняет non-UTF-8 paths для backup/restore. Тесты используют fake SecretStore и временный mock helper, включая locked/missing и неподтверждённое удаление.

Публичные domain DTO/порты и CONTRACT_VERSION=1 сохранены; SecretValue получил Zeroizing без изменения wire-формата. Concrete API подключены к gateway/profiles, Council, Claude bridge/mod и CLI. Отдельный secret-bearing IPC не реализован и не требуется текущему потоку: plugin работает только с metadata, ключи вводятся через CLI.

## Transport 03

ConnectionLease удерживается от получения snapshot до завершения HTTP/SSE, всех retry и вызовов sink. Ротация не меняет ключ/профиль выполняющегося запроса; удаление активного ID запрещено. Синхронный acquire выполняется в spawn_blocking, чтобы vault не блокировал runtime. Deadline включает получение ключа, подключение, retry и чтение потока. Cancellation проверяется примерно каждые 10 ms и перед каждым emit; HTTP future/response при отмене/timeout отбрасывается. Уже начатый синхронный vault backend не прерывается: worker завершает чтение и отбрасывает lease/ключ, HTTP после отмены не начинает. Helpers SecretToolStore имеют собственное ограничение ожидания 10 секунд; shutdown runtime может ждать завершения worker.

Пустой/root base URL получает префикс `/v1`; существующий path сохраняется без последнего `/`. Затем добавляется `/messages`, `/chat/completions` либо `/responses`. Anthropic получает только x-api-key и anthropic-version 2023-06-01; OpenAI — Authorization Bearer. HeaderValue помечен sensitive, временный буфер credentials Zeroizing. Redirects полностью запрещены, Referer выключен; сырые HTTP/backend ошибки, response body/headers не попадают в диагностику. HTTP/TLS библиотеки могут владеть внутренними копиями ключа, гарантии их zeroization нет.

Автоматический retry reqwest выключен. Собственная политика: не более одного повтора при connect error до ответа либо HTTP 429/5xx; до этого полезных событий нет. Задержка 100 ms, целочисленный Retry-After до 2 s; большее значение завершает ошибкой. После успешного HTTP ответа повторов нет даже при malformed SSE, EOF или provider error; частично выданные события не воспроизводятся. Операция, которую сервер мог исполнить до disconnect, автоматически не переотправляется.

SSE обязателен по Content-Type. Decoder работает с байтами: JSON/UTF-8 могут быть разрезаны в любом месте; поддержаны BOM, comments, multiline data, LF/CRLF/CR. До terminal требуется корректное завершение всех блоков и provider marker: message_stop, Chat [DONE], Responses completed/incomplete. Незавершённые UTF-8/JSON/event/tool arguments или EOF без terminal дают Error; уже выданные события сохраняются независимо от границ чанков. Лимиты: 1 MiB на SSE line/event и JSON одного tool, до 1024 blocks/tools/items; Responses хранит до 8 MiB текста одного part для сверки done/aggregate. Эти пределы не являются общим memory budget.

Tool ID/name/arguments объединяются отдельно по upstream index/item_id. ToolEnd выдаётся после проверки JSON object; пустые аргументы нормализуются в `{}`. Anthropic/Responses отдают tool deltas сразу; Chat ждёт finish_reason, чтобы не выдать неполные ID/name, затем выдаёт сохранённые fragments каждого tool. Взаимное чередование разных Chat tools не сохраняется, порядок fragments каждого — сохраняется. Usage выдаётся один раз перед Finished: Anthropic input включает обычные + cache creation + cache read tokens; Chat prompt/completion; Responses input/output. Отсутствующая финальная Chat usage допускается: output оценивается по числу символов reasoning/content/tool-аргументов, input оценивает агент.

Не представимые domain возможности явно Unsupported: Anthropic redacted thinking и Responses thinking/reasoning blocks, refusal, audio, встроенные server tools, annotations, несколько Chat choices, устаревший function_call. Anthropic `thinking`/`thinking_delta`/`signature_delta` и OpenAI Chat delta поля `reasoning_content`/`reasoning` декодируются в `StreamEvent::ReasoningDelta` (текст ответа не искажается), а повторный идентичный usage-чанк допускается; конфликтующий usage — ошибка. OpenAI не имеет эквивалента ToolResult.is_error: true отклоняется до HTTP; Anthropic сохраняет флаг. Частично сформированный tool при Length не выдаёт ToolEnd/Finished, возвращается ошибка. HttpModelTransport вызывает ClientAdapters для профиля текущего подключения. Default использует прежние кодировщики и декодеры для трёх протоколов. Все четыре профиля используют общий кодировщик выбранного протокола и User-Agent AccordCode по умолчанию. Сохраняются пользовательские заголовки. В `stream_private` добавлены события повтора, проверка текста на возврат ключа и фильтрация аргументов инструментов и reasoning. Обычный ModelTransport сохраняет свой контракт событий.

Публичные domain DTO/порты и CONTRACT_VERSION=1 сохранены. Потребители (локальный server, profiles, Council, CLI-чат) используют `accordcode_gateway::HttpModelTransport` через ModelTransport с сохранением cancellation/lease/sink semantics. Transport не является lossless native Claude passthrough; native Claude идёт через LocalGateway.

Проверки: `crates/gateway/src/protocol_tests.rs`, unit SSE в src/sse.rs и `crates/gateway/tests/transports.rs`; фиктивные fixtures в `tests/fixtures/protocols/{anthropic,openai_chat,openai_responses}.sse`. Только fake SecretStore + loopback mock, без реальных ключей/платных API. Все возможные двухчастные разрезы fixtures, byte-by-byte, две tool calls, HTTP 401/429/503, bounded retry/no replay, ошибки provider, неполный EOF/JSON/UTF-8, redirect origin, закрытие соединения при timeout/cancel, sink error, rotation/lease и медленный vault проверяются локально.

Официальные источники схем: [Anthropic SDK](https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts), [OpenAI OpenAPI](https://github.com/openai/openai-openapi), [reqwest](https://docs.rs/reqwest/0.13.5/reqwest/), [Tokio spawn_blocking](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html). Context7 использован точечно; live совместимость с сервисами не подтверждалась.

## Native gateway и запуск 04

`LocalGateway::bind(Arc<FileConnectionStore<S>>, ConnectionId, Duration)` → private gateway; `base_url()`, `process_token()` (SecretValue без Debug/Serialize), consuming async `shutdown()`. bind проверяет ID, слушает только 127.0.0.1:0; отдельный случайный 256-bit token на instance из /dev/urandom. Нужен Tokio runtime с I/O/time. Выбранный ID не приходит в HTTP body/маршруте; профиль/ключ берутся через acquire на каждый запрос, lease живёт до Drop downstream body. Ротация во время запроса не меняет snapshot.

Вход — только native Anthropic POST `/v1/messages` и `/v1/messages/count_tokens`, без query либо ровно `beta=true`. Absolute URI, другие методы/маршруты/query отвергаются. Ровно один x-api-key либо Authorization Bearer process token, строгий Host=выданный loopback address, Origin запрещён. Не CORS/open proxy. Число соединений ≤32, headers ≤128/64 KiB, header timeout 10 s, body ≤32 MiB; deadline включает body/acquire/upstream/stream (bridge 300 s). No-proxy/redirect/retry/referer для upstream; маршрут строится только из сохранённого URL и одного из двух суффиксов.

Anthropic→Anthropic: body пересылается побайтово после проверки JSON object/messages/model allowlist. Не прогоняется через NormalizedRequest, не переписывает model/system/cache/tool schemas/results/thinking/signatures/metadata/неизвестные поля. Semantic request headers (anthropic-*, x-anthropic-*, x-stainless-*, user-agent/x-app, accept/content-type) сохраняются, transport/hop/auth/cookie/forwarding/browser headers удаляются; process token заменяется vault x-api-key перед send. Это сохранение native семантики, не прозрачность произвольных HTTP headers. Только uncompressed JSON. Успешные JSON/SSE bytes сохраняются; SSE проверяется на framing/JSON/event type и terminal message_stop/error, неизвестные native events не теряются. Неполный EOF или timeout/disconnect закрывает response с transport error, без синтетического успеха/повторного запроса. Лимит SSE event 1 MiB. Upstream должен сам поддерживать native betas и возможности модели.

Native Claude→OpenAI Chat/Responses сейчас **Unsupported**: HTTP 501 unsupported_error до upstream, bridge отклоняет такой профиль до child spawn. Это явный предел 04; нормализованные OpenAI transports из 03 работают для domain-запросов, но не доказывают lossless native conversion. Нет скрытого удаления thinking/system blocks/tools/cache полей.

HTTP upstream ошибки сохраняют status, body/headers заменяются безопасным native error envelope; 3xx → 502 без Location/следования. В native ветке retry нет. SSE provider error передаётся как часть native stream без логирования текста; upstream может сам вернуть конфиденциальные данные, gateway не является DLP-фильтром успешного payload. Drop downstream connection/body отменяет pending send/read и worker; shutdown abort+join соединений, releases leases. Начатый sync vault helper может завершаться отдельно до собственного timeout, как в 03.

`ClaudeProcessBridge::new(store, id, ProcessOptions { config_dir: Option<PathBuf>, arguments: Vec<OsString> })` реализует domain ClaudeBridge. CLI `accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]` использует SecretToolStore и executable `claude` из PATH, cwd проекта; без явного ID берёт сохранённое активное подключение. `ConnectionsUi` создаёт приватный временный plugin с `/accord-connections` и `/accord-council`, передаёт его через `plugin_dir`/`--plugin-dir` и удаляет после выхода. `ClaudeLaunch`/CONTRACT_VERSION не менялись. Default config_dir=None сохраняет штатные settings sources/memory/hooks/skills/permissions/auth механизмы; upstream выбран процессными gateway variables. Первый model_ids — default model/aliases, другие разрешённые модели выбираются штатным --model.

Gateway передаётся child env и session-only `--settings <temp path>` с env overrides: пользовательский/project env иначе перекрывает shell. Temp dir0700/file0600 удаляются при завершении/ошибке/drop. Там только локальный process token, **никогда upstream key**. Process token доступен этому же Unix user/дочерним hooks/tools через environment; это не изоляция от своего пользователя. SIGKILL/crash может оставить неработающий token/temp settings: gateway умирает вместе с процессом. Existing config files и установка Claude не меняются; updater/nonessential traffic выключены только у child. Managed policy имеет более высокий приоритет; её не обходить, конфликт маршрутизации требует отдельного решения. --settings/--setting-sources в дополнительных arguments запрещены для сохранения routing overrides.

Native stdin/stdout/stderr наследуются без PTY-копии. Child отдельная process group; tty передаётся foreground group и восстанавливается вместе с termios. SIGINT перенаправляется в child (native отмена), SIGTERM/SIGHUP/domain cancel → TERM, ожидание 1 s, KILL и wait; после обычного exit убираются члены группы. Drop run future убивает группу/child и gateway. Процессы, покинувшие группу через setsid, не покрыты; SIGKILL родителя не даёт выполнить cleanup. Интерактивный Ctrl-Z/job control не реализован. Rust `append_plan` возвращает Unsupported; передача Council в черновик сделана в mod через `prompt.fill` и подтверждается только после успешной вставки.

Проверки: gateway/tests/server.rs (две связи/ключи, byte-identical native fields/tools/SSE/count_tokens, auth/routes/unknown ID, 401/429/503/redirect, EOF/timeout/disconnect до/после headers, lease/shutdown); claude-bridge/tests/lifecycle.rs (private settings/env, cleanup/drop/cancel/process group, launch failure). Opt-in installed Claude probe подтвердил native Read/Write schema, успешный Read, CLAUDE.md/skills и SessionStart/UserPromptSubmit/PreToolUse/PostToolUse через gateway с fake vault/mock upstream. Controlling-terminal probe подтвердил foreground/termios restore; весь интерактивный TUI не принимался. Live API/реальные ключи не использовались.

Новые direct dependencies: hyper=1.13.1 server/http1, hyper-util=0.1.22 tokio, http-body-util=0.1.5 (уже были транзитивными), nix=0.31.4 signal/term/process; Tokio добавлены process/signal. Context7 официальные Hyper/Tokio/Claude gateway/settings docs проверены; точного nix result не было, API сверены с локальным официальным source и компиляцией.

## Реализованные модули и пути

Все перечисленные crate подключены в корневой `Cargo.toml` и используют `accordcode-domain`; публичные DTO и `CONTRACT_VERSION` остались версии 1.

| Работа | Исходники и проверки |
| --- | --- |
| Подключения/секреты | `crates/connections/src/{lib,store,secrets}.rs`; `crates/connections/tests/storage.rs`. |
| Gateway и transport | `crates/gateway/src/{lib,transport,sse,anthropic,openai_chat,openai_responses,server,routing,session,probe,profiles}.rs`; `crates/gateway/tests/{server,transports,profiles}.rs`. |
| Профили клиента | `crates/gateway/src/profiles.rs`, `crates/gateway/tests/profiles.rs`. |
| Council | `crates/council/src/{lib,rounds,state,persistence}.rs`; `crates/council/tests/{rounds,persistence}.rs`. |
| Claude bridge | `crates/claude-bridge/src/{lib,process,connections_ui,council_ui,handoff}.rs`; `crates/claude-bridge/tests/{lifecycle,council_session}.rs`. |
| Собственный mod | `plugin/.claude-plugin/plugin.json`, `plugin/hooks/hooks.json`, `plugin/hooks/register.js`; generated `plugin/.claude-plugin/types/` исключён из Git. |
| CLI и TUI | `crates/cli/src/{main,terminal,commands,council_engine,terminal_input,connections,tui,tui_input,tui_theme,tui_connections,agent,config,models,session,tools}.rs`; `docs/quickstart.md`, `docs/claude-integration.md`. |
| CI | `.github/workflows/ci.yml`: fmt, clippy, node --check, workspace tests без live API. |

Изменения domain затрагивают всех перечисленных потребителей. Не менять исходный OpenCode или установку Claude.

## Профили клиента (05)

`accordcode_gateway::ClientAdapters` реализует domain ClientAdapter. Реестр выбирает кодировщик по паре профиля и протокола. `AdaptedRequest.path` относителен API base URL (например, `messages`), заголовки не содержат credentials. HTTP transport добавляет credential после адаптации и использует существующий декодер выбранного протокола.

Нативный Claude принимает Default и ClaudeCode на Anthropic Messages. Для нормализованных запросов Default разрешён с любым из трёх протоколов, ClaudeCode — с Anthropic Messages, Codex — с OpenAI Responses, OpenCode — со всеми тремя (общие кодировщики, без эмуляции клиентов). Gateway проверяет пару по снимку подключения на каждом запросе, bridge повторяет проверку до запуска клиента. Domain DTO, порты и CONTRACT_VERSION сохранены. Матрица, версии клиентов и ограничения probe — в [совместимости](compatibility.md).

## Council

`Council::new(Arc<dyn ModelTransport>)` принимает существующий transport. `CouncilDriver::run` работает в памяти. Для возобновления используется `Checkpoint::new` и `Council::resume` с синхронным callback атомарной записи. Снимок содержит задачу, ответы и usage. Хранить снимки в приватном хранилище сессии. Порядок стадий фиксирован. Возобновление повторяет только незавершённые вызовы и может повторно выдать уже готовый черновик.

В стадии до четырёх параллельных вызовов. Каждый видит задачу и только завершённые стадии. Инструменты отключены. Сбой участника публикуется как Member/Error. Стадия с пропуском останавливает запуск. Пользователь может возобновить с пропусков или завершить обсуждение. Даже при полном раунде итог ведущего остаётся черновиком.

Лимиты: 32 КиБ на задачу и ответ, один общий таймаут на попытку запуска, предел выходных токенов на вызов и бюджет по usage. Выходной лимит распределяется по оставшемуся бюджету. Входные токены провайдер сообщает после отправки, поэтому уже начатая стадия может превысить бюджет. При превышении дальнейшие вызовы прекращаются. Расход прерванных запросов может отсутствовать в usage. Текст публикуется одним событием после получения полного допустимого ответа.


`Council::resume_with_progress` сохраняет поток подтверждённых событий
`resume` и принимает отдельный callback предварительного вывода. Пустая
`Member/TextDelta` обозначает начало попытки, последующие дельты идут
из транспорта до сохранения checkpoint. Предварительный текст может
пропасть после сбоя или отмены. Для возобновления и восстановления (09)
использовать checkpoint, а для интерфейса текущей попытки поток progress.
Domain DTO и CONTRACT_VERSION остались прежними.


Задача 09 сохраняет checkpoint через `SessionStore` в отдельном приватном
подкаталоге хранилища. Rust RPC проверяет ConnectionId и model ID при
возобновлении и записывает устойчивый handoff ID до изменения черновика.
Подтверждение относится к вставке черновика; модельный вызов из неё не
запускается. Для задачи 10 формат и сценарии восстановления описаны в
`docs/session-format.md`. Автотест
`crates/claude-bridge/tests/council_session.rs` покрывает смешанные
протоколы, перезапуск, неопределённый и подтверждённый handoff, а также
отказ Resume при отсутствующем ключе или подключении.

Входной `ContentBlock::Image` содержит `media_type` (PNG, JPEG, GIF, WebP) и base64 `data`, допускается только в сообщении пользователя. CLI раскрывает маркеры `[image:/absolute/path]` текущего запроса только в копии для API; история сохраняет маркер, а не содержимое изображения. Размер файла ограничен 10 МиБ.

`ModelInfo.context_window` — необязательный размер контекста модели из `/models`; старые записи кэша без этого поля остаются совместимыми. Неподтверждённое значение заменяется настройкой `context_window`.

## Desktop transcript (0.1.4)

События platform SSE `text_delta`, `reasoning_delta`, `metrics` и `message_complete` содержат `prompt_id` и нулевой `response_index`. Последнее событие содержит итоговые `text`, `reasoning`, `tool_calls` и `interrupted`. `tool_start`, `tool_result`, `permission_request` и `permission_resolved` используют индекс ответа, породившего вызов. Ключ карточки — пара `response_index` и ID вызова внутри текущего prompt; запрос разрешения связывается через `call_id` и уникальный `request_id`, а не имя инструмента. События и восстановление истории согласуются без дублей; старые записи без ID используют совместимый fallback.

Метрики ответа расширены необязательными `observed_ttft_ms`, `text_tokens_per_second`, `reasoning_chars_per_second`. Последняя измеряется по поступившим Unicode-символам reasoning; скорость текстовых токенов показывается лишь при наличии подходящей статистики провайдера. Отсутствующие значения не подменяются оценками. Старые сессии читаются без миграции.

## Platform prompt and approval lifecycle

`POST /api/v1/sessions/{id}/messages` сохраняет отдельное пользовательское сообщение до ответа 202. В ответе есть номер `turn`; в `running.turn` возвращается тот же номер. История передаётся провайдеру без второго добавления текущего сообщения. Событие `finished` публикуется после освобождения слота текущего запроса; новый запрос не может вклиниться между очисткой и этим событием.

`/sessions/{id}/tools` дополнительно возвращает `response_index` для каждого инструмента; одинаковые provider ID в разных ответах не объединяются. `permission_request` связывает точный вызов с уникальным `request_id`; каждое разрешение разрешается один раз. Отмена закрывает ожидающие запросы и запрещает позднее подтверждение; уже начатое изменение не откатывается автоматически. Парное устройство без согласия на доступ к файлам не может разрешить инструменты, а разрешения Council требуют администратора. ACP использует идентификатор вида `prompt_id:response_index:call_id` и обновляет ту же карточку вызова при запросе разрешения.

## Platform lifecycle (0.1.5)

A prompt accepted with HTTP 202 has already been persisted as one UserMessage.
Provider history uses that durable message exactly once. While a prompt is
running, approvals are bound to its session, prompt and tool call, and a
terminal event releases the runner for the next prompt. Cancellation invalidates
pending approvals; a late reply cannot dispatch a tool. Paired read-only
devices cannot resolve write approvals. The Android client uses the same
loopback HTTP API and SSE, not a second agent implementation. The optional
ARM64 Linux guest preserves the engine's real Bubblewrap namespace boundary.
