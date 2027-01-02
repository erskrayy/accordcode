# Контракты AccordCode v1

Ядро включает domain, connections, gateway, claude-bridge, providers и CLI accordcode. Общие типы экспортирует `crates/domain/src/lib.rs`. Gateway включает ModelTransport для всех профилей на трёх протоколах и отдельный native Messages server. Для интерактивного Claude Code есть модуль `plugin/`.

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
| NormalizedRequest | model, optional system, messages, tools, limits(max_output_tokens, timeout_ms), optional temperature, reasoning_effort (auto по умолчанию; low/medium/high/xhigh/max). Auto не отправляет параметры reasoning. Явные уровни разрешены адаптерами OpenAI только на официальном https://api.openai.com endpoint для o3/o3-mini/o4-mini/gpt-5/gpt-5-mini/gpt-5-nano (low/medium/high), а также документированных GPT-6 Responses моделей (включая GPT-6.1/6.2 Sol, low–max); остальные модели, сторонние endpoint и текущий Anthropic adapter применяют Auto без неподдерживаемых параметров. Это консервативный список адаптера, а не утверждение о возможностях произвольного совместимого endpoint. Message: User/Assistant + Text/ToolUse/ToolResult. ToolDefinition содержит JSON schema. |
| StreamEvent | TextDelta, ToolStart, ToolInputDelta, ToolEnd по block_index; Usage, Finished, Error, Cancelled. Накапливать partial_json в порядке событий, разбирать итоговый tool JSON после ToolEnd. |

`NormalizedRequest::validate` обязателен до любых I/O; serde сам проверяет ID, enum и структуру JSON. `connections::validate_profile` вызывается при сохранении и загрузке: непустое имя без control chars, как минимум один непустой ручной model_id, абсолютный HTTPS или loopback HTTP URL без credentials/query/fragment/whitespace/backslash. Enum протокола и профиля независимы; проверка поддерживаемых пар выполняется в gateway при исполнении. Никаких секретов в ID, metadata, prompt, argv, error.message или логах. `AccordError` содержит безопасное сообщение и ErrorKind; connections заменяет сырые ошибки backend статическими сообщениями.

`NormalizedRequest` обслуживает собственные запросы поддержанные адаптации. Его нельзя использовать для потерьного преобразования родного HTTP Claude: default passthrough gateway обязан сохранять исходные body/headers, неизвестные поля и beta-параметры. Формат нормализованных запросов не объявлен полной моделью Messages API.

## Интерфейсы

Объявления: `crates/domain/src/ports.rs`. ConnectionStore/SecretStore реализованы в connections, ModelTransport — в gateway. Асинхронные операции возвращают `Task` = boxed Send Future<Result<T>>, поток выдаётся через EventSink без привязки domain к runtime/HTTP-библиотеке. Sink error прекращает работу; emit вызывается последовательно. Chat буферизует tool metadata/arguments до finish_reason, сохраняя порядок дельт внутри каждого вызова.

| Интерфейс | Реализация и обязательство |
| --- | --- |
| ConnectionStore | FileConnectionStore<S>: list/get/put/delete. put валидирует metadata, сохраняет существующий SecretRef; для вставки с готовым уникальным SecretRef ключ уже должен быть в SecretStore. Для нового/замены ключа использовать create/save. delete активного ID возвращает явную ошибку. |
| SecretStore | read/write/delete по SecretRef, отсутствующий ключ → None; delete идемпотентен. SecretToolStore: только OS Secret Service через фиксированный /usr/bin/secret-tool, без plaintext fallback. Ошибки не содержат stderr/значения ключей. |
| ModelTransport | HttpModelTransport<S>::new(Arc<FileConnectionStore<S>>), S: SecretStore + 'static; stream(request, cancellation, emit). До отправки validate/проверка отмены; инструменты не исполняет. Concrete transport требует активный Tokio runtime с I/O/time; domain runtime не выбирает. |
| ClientAdapter | supports(protocol, profile), adapt(connection, request) → path/headers/JSON body. Неподдержанное → Unsupported, не незаметный Default. headers не содержат credentials: transport добавляет их после получения SecretValue. |
| ClaudeBridge | ClaudeProcessBridge<S>::run запускает отдельно установленный настоящий клиент с LocalGateway; непустой plugin_dir передаётся --plugin-dir. Rust append_plan по-прежнему возвращает Unsupported. |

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

Публичные domain DTO/порты и CONTRACT_VERSION=1 сохранены; SecretValue получил Zeroizing без изменения wire-формата. Concrete API подключены к gateway/profiles, Claude bridge/mod и CLI. Отдельный secret-bearing IPC не реализован и не требуется текущему потоку: plugin работает только с metadata, ключи вводятся через CLI.

## Transport 03

ConnectionLease удерживается от получения snapshot до завершения HTTP/SSE, всех retry и вызовов sink. Ротация не меняет ключ/профиль выполняющегося запроса; удаление активного ID запрещено. Синхронный acquire выполняется в spawn_blocking, чтобы vault не блокировал runtime. Deadline включает получение ключа, подключение, retry и чтение потока. Cancellation проверяется примерно каждые 10 ms и перед каждым emit; HTTP future/response при отмене/timeout отбрасывается. Уже начатый синхронный vault backend не прерывается: worker завершает чтение и отбрасывает lease/ключ, HTTP после отмены не начинает. Helpers SecretToolStore имеют собственное ограничение ожидания 10 секунд; shutdown runtime может ждать завершения worker.

Пустой/root base URL получает префикс `/v1`; существующий path сохраняется без последнего `/`. Затем добавляется `/messages`, `/chat/completions` либо `/responses`. Anthropic получает только x-api-key и anthropic-version 2023-06-01; OpenAI — Authorization Bearer. HeaderValue помечен sensitive, временный буфер credentials Zeroizing. Redirects полностью запрещены, Referer выключен; сырые HTTP/backend ошибки, response body/headers не попадают в диагностику. HTTP/TLS библиотеки могут владеть внутренними копиями ключа, гарантии их zeroization нет.

Автоматический retry reqwest выключен. Собственная политика: не более одного повтора при connect error до ответа либо HTTP 429/5xx; до этого полезных событий нет. Задержка 100 ms, целочисленный Retry-After до 2 s; большее значение завершает ошибкой. После успешного HTTP ответа повторов нет даже при malformed SSE, EOF или provider error; частично выданные события не воспроизводятся. Операция, которую сервер мог исполнить до disconnect, автоматически не переотправляется.

SSE обязателен по Content-Type. Decoder работает с байтами: JSON/UTF-8 могут быть разрезаны в любом месте; поддержаны BOM, comments, multiline data, LF/CRLF/CR. До terminal требуется корректное завершение всех блоков и provider marker: message_stop, Chat [DONE], Responses completed/incomplete. Незавершённые UTF-8/JSON/event/tool arguments или EOF без terminal дают Error; уже выданные события сохраняются независимо от границ чанков. Лимиты: 1 MiB на SSE line/event и JSON одного tool, до 1024 blocks/tools/items; Responses хранит до 8 MiB текста одного part для сверки done/aggregate. Эти пределы не являются общим memory budget.

Tool ID/name/arguments объединяются отдельно по upstream index/item_id. ToolEnd выдаётся после проверки JSON object; пустые аргументы нормализуются в `{}`. Anthropic/Responses отдают tool deltas сразу; Chat ждёт finish_reason, чтобы не выдать неполные ID/name, затем выдаёт сохранённые fragments каждого tool. Взаимное чередование разных Chat tools не сохраняется, порядок fragments каждого — сохраняется. Usage выдаётся один раз перед Finished: Anthropic input включает обычные + cache creation + cache read tokens; Chat prompt/completion; Responses input/output. Отсутствующая финальная Chat usage допускается: output оценивается по числу символов reasoning/content/tool-аргументов, input оценивает агент.

Не представимые domain возможности явно Unsupported: Anthropic redacted thinking и Responses thinking/reasoning blocks, refusal, audio, встроенные server tools, annotations, несколько Chat choices, устаревший function_call. Anthropic `thinking`/`thinking_delta`/`signature_delta` и OpenAI Chat delta поля `reasoning_content`/`reasoning` декодируются в `StreamEvent::ReasoningDelta` (текст ответа не искажается), а повторный идентичный usage-чанк допускается; конфликтующий usage — ошибка. OpenAI не имеет эквивалента ToolResult.is_error: true отклоняется до HTTP; Anthropic сохраняет флаг. Частично сформированный tool при Length не выдаёт ToolEnd/Finished, возвращается ошибка. HttpModelTransport вызывает ClientAdapters для профиля текущего подключения. Default использует прежние кодировщики и декодеры для трёх протоколов. Все четыре профиля используют общий кодировщик выбранного протокола и User-Agent AccordCode по умолчанию. Сохраняются пользовательские заголовки, кроме трёх удалённых встроенных значений User-Agent; старые значения остаются читаемыми в метаданных. В `stream_private` добавлены события повтора, проверка текста на возврат ключа и фильтрация аргументов инструментов и reasoning. Обычный ModelTransport сохраняет свой контракт событий.

Публичные domain DTO/порты и CONTRACT_VERSION=1 сохранены. Потребители (локальный server, profiles, CLI-чат) используют `accordcode_gateway::HttpModelTransport` через ModelTransport с сохранением cancellation/lease/sink semantics. Transport не является lossless native Claude passthrough; native Claude идёт через LocalGateway.

Проверки: `crates/gateway/src/protocol_tests.rs`, unit SSE в src/sse.rs и `crates/gateway/tests/transports.rs`; фиктивные fixtures в `tests/fixtures/protocols/{anthropic,openai_chat,openai_responses}.sse`. Только fake SecretStore + loopback mock, без реальных ключей/платных API. Все возможные двухчастные разрезы fixtures, byte-by-byte, две tool calls, HTTP 401/429/503, bounded retry/no replay, ошибки provider, неполный EOF/JSON/UTF-8, redirect origin, закрытие соединения при timeout/cancel, sink error, rotation/lease и медленный vault проверяются локально.

Официальные источники схем: [Anthropic SDK](https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/messages/messages.ts), [OpenAI OpenAPI](https://github.com/openai/openai-openapi), [reqwest](https://docs.rs/reqwest/0.13.5/reqwest/), [Tokio spawn_blocking](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html). Context7 использован точечно; live совместимость с сервисами не подтверждалась.

## Native gateway и запуск 04

`LocalGateway::bind(Arc<FileConnectionStore<S>>, ConnectionId, Duration)` → private gateway; `base_url()`, `process_token()` (SecretValue без Debug/Serialize), consuming async `shutdown()`. bind проверяет ID, слушает только 127.0.0.1:0; отдельный случайный 256-bit token на instance из /dev/urandom. Нужен Tokio runtime с I/O/time. Выбранный ID не приходит в HTTP body/маршруте; профиль/ключ берутся через acquire на каждый запрос, lease живёт до Drop downstream body. Ротация во время запроса не меняет snapshot.

Вход — только native Anthropic POST `/v1/messages` и `/v1/messages/count_tokens`, без query либо ровно `beta=true`. Absolute URI, другие методы/маршруты/query отвергаются. Ровно один x-api-key либо Authorization Bearer process token, строгий Host=выданный loopback address, Origin запрещён. Не CORS/open proxy. Число соединений ≤32, headers ≤128/64 KiB, header timeout 10 s, body ≤32 MiB; deadline включает body/acquire/upstream/stream (bridge 300 s). No-proxy/redirect/retry/referer для upstream; маршрут строится только из сохранённого URL и одного из двух суффиксов.

Anthropic→Anthropic: body пересылается побайтово после проверки JSON object/messages/model allowlist. Не прогоняется через NormalizedRequest, не переписывает model/system/cache/tool schemas/results/thinking/signatures/metadata/неизвестные поля. Semantic request headers (anthropic-*, x-anthropic-*, x-stainless-*, user-agent/x-app, accept/content-type) сохраняются, transport/hop/auth/cookie/forwarding/browser headers удаляются; process token заменяется vault x-api-key перед send. Это сохранение native семантики, не прозрачность произвольных HTTP headers. Только uncompressed JSON. Успешные JSON/SSE bytes сохраняются; SSE проверяется на framing/JSON/event type и terminal message_stop/error, неизвестные native events не теряются. Неполный EOF или timeout/disconnect закрывает response с transport error, без синтетического успеха/повторного запроса. Лимит SSE event 1 MiB. Upstream должен сам поддерживать native betas и возможности модели.

Native Claude→OpenAI Chat/Responses сейчас **Unsupported**: HTTP 501 unsupported_error до upstream, bridge отклоняет такой профиль до child spawn. Это явный предел 04; нормализованные OpenAI transports из 03 работают для domain-запросов, но не доказывают lossless native conversion. Нет скрытого удаления thinking/system blocks/tools/cache полей.

HTTP upstream ошибки сохраняют status, body/headers заменяются безопасным native error envelope; 3xx → 502 без Location/следования. В native ветке retry нет. SSE provider error передаётся как часть native stream без логирования текста; upstream может сам вернуть конфиденциальные данные, gateway не является DLP-фильтром успешного payload. Drop downstream connection/body отменяет pending send/read и worker; shutdown abort+join соединений, releases leases. Начатый sync vault helper может завершаться отдельно до собственного timeout, как в 03.

`ClaudeProcessBridge::new(store, id, ProcessOptions { config_dir: Option<PathBuf>, arguments: Vec<OsString> })` реализует domain ClaudeBridge. CLI `accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]` использует SecretToolStore и executable `claude` из PATH, cwd проекта; без явного ID берёт сохранённое активное подключение. `ConnectionsUi` создаёт приватный временный plugin с `/accord-connections`, передаёт его через `plugin_dir`/`--plugin-dir` и удаляет после выхода. `ClaudeLaunch`/CONTRACT_VERSION не менялись. Default config_dir=None сохраняет штатные settings sources/memory/hooks/skills/permissions/auth механизмы; upstream выбран процессными gateway variables. Первый model_ids — default model/aliases, другие разрешённые модели выбираются штатным --model.

Gateway передаётся child env и session-only `--settings <temp path>` с env overrides: пользовательский/project env иначе перекрывает shell. Temp dir0700/file0600 удаляются при завершении/ошибке/drop. Там только локальный process token, **никогда upstream key**. Process token доступен этому же Unix user/дочерним hooks/tools через environment; это не изоляция от своего пользователя. SIGKILL/crash может оставить неработающий token/temp settings: gateway умирает вместе с процессом. Existing config files и установка Claude не меняются; updater/nonessential traffic выключены только у child. Managed policy имеет более высокий приоритет; её не обходить, конфликт маршрутизации требует отдельного решения. --settings/--setting-sources в дополнительных arguments запрещены для сохранения routing overrides.

Native stdin/stdout/stderr наследуются без PTY-копии. Child отдельная process group; tty передаётся foreground group и восстанавливается вместе с termios. SIGINT перенаправляется в child (native отмена), SIGTERM/SIGHUP/domain cancel → TERM, ожидание 1 s, KILL и wait; после обычного exit убираются члены группы. Drop run future убивает группу/child и gateway. Процессы, покинувшие группу через setsid, не покрыты; SIGKILL родителя не даёт выполнить cleanup. Интерактивный Ctrl-Z/job control не реализован. Rust `append_plan` возвращает Unsupported.

Проверки: gateway/tests/server.rs (две связи/ключи, byte-identical native fields/tools/SSE/count_tokens, auth/routes/unknown ID, 401/429/503/redirect, EOF/timeout/disconnect до/после headers, lease/shutdown); claude-bridge/tests/lifecycle.rs (private settings/env, cleanup/drop/cancel/process group, launch failure). Opt-in installed Claude probe подтвердил native Read/Write schema, успешный Read, CLAUDE.md/skills и SessionStart/UserPromptSubmit/PreToolUse/PostToolUse через gateway с fake vault/mock upstream. Controlling-terminal probe подтвердил foreground/termios restore; весь интерактивный TUI не принимался. Live API/реальные ключи не использовались.

Новые direct dependencies: hyper=1.13.1 server/http1, hyper-util=0.1.22 tokio, http-body-util=0.1.5 (уже были транзитивными), nix=0.31.4 signal/term/process; Tokio добавлены process/signal. Context7 официальные Hyper/Tokio/Claude gateway/settings docs проверены; точного nix result не было, API сверены с локальным официальным source и компиляцией.

## Реализованные модули и пути

Все перечисленные crate подключены в корневой `Cargo.toml` и используют `accordcode-domain`; публичные DTO и `CONTRACT_VERSION` остались версии 1.

| Работа | Исходники и проверки |
| --- | --- |
| Подключения/секреты | `crates/connections/src/{lib,store,secrets}.rs`; `crates/connections/tests/storage.rs`. |
| Gateway и transport | `crates/gateway/src/{lib,transport,sse,anthropic,openai_chat,openai_responses,server,routing,session,probe,profiles}.rs`; `crates/gateway/tests/{server,transports,profiles}.rs`. |
| Профили клиента | `crates/gateway/src/profiles.rs`, `crates/gateway/tests/profiles.rs`. |
| Claude bridge | `crates/claude-bridge/src/{lib,process,connections_ui}.rs`; `crates/claude-bridge/tests/lifecycle.rs`. |
| Собственный mod | `plugin/.claude-plugin/plugin.json`, `plugin/hooks/hooks.json`, `plugin/hooks/register.js`; generated `plugin/.claude-plugin/types/` исключён из Git. |
| CLI и TUI | `crates/cli/src/{main,terminal,commands,terminal_input,connections,tui,tui_input,tui_theme,tui_connections,agent,config,models,session,tools}.rs`; `docs/quickstart.md`, `docs/claude-integration.md`. |
| CI | `.github/workflows/ci.yml`: fmt, clippy, node --check, workspace tests без live API. |

Изменения domain затрагивают всех перечисленных потребителей. Не менять исходный OpenCode или установку Claude.

## Профили клиента (05)

`accordcode_gateway::ClientAdapters` реализует domain ClientAdapter. Реестр выбирает кодировщик по паре профиля и протокола. `AdaptedRequest.path` относителен API base URL (например, `messages`), заголовки не содержат credentials. HTTP transport добавляет credential после адаптации и использует существующий декодер выбранного протокола.

Нативный Claude принимает Default и ClaudeCode на Anthropic Messages. Для нормализованных запросов Default разрешён с любым из трёх протоколов, ClaudeCode — с Anthropic Messages, Codex — с OpenAI Responses, OpenCode — со всеми тремя (общие кодировщики, без эмуляции клиентов). Gateway проверяет пару по снимку подключения на каждом запросе, bridge повторяет проверку до запуска клиента. Domain DTO, порты и CONTRACT_VERSION сохранены. Матрица, версии клиентов и ограничения probe — в [совместимости](compatibility.md).

## Desktop transcript

События platform SSE `text_delta`, `reasoning_delta`, `metrics` и `message_complete` содержат `prompt_id` и нулевой `response_index`. Последнее событие содержит итоговые `text`, `reasoning`, `tool_calls` и `interrupted`. `tool_start`, `tool_result`, `permission_request` и `permission_resolved` используют индекс ответа, породившего вызов. Ключ карточки — пара `response_index` и ID вызова внутри текущего prompt; запрос разрешения связывается через `call_id` и уникальный `request_id`, а не имя инструмента. События и восстановление истории согласуются без дублей; старые записи без ID используют совместимый fallback.

Метрики ответа расширены необязательными `observed_ttft_ms`, `text_tokens_per_second`, `reasoning_chars_per_second`. Последняя измеряется по поступившим Unicode-символам reasoning; скорость текстовых токенов показывается лишь при наличии подходящей статистики провайдера. Отсутствующие значения не подменяются оценками. Старые сессии читаются без миграции.

## Platform prompt and approval lifecycle

`POST /api/v1/sessions/{id}/messages` сохраняет отдельное пользовательское сообщение до ответа 202. В ответе есть номер `turn`; в `running.turn` возвращается тот же номер. История передаётся провайдеру без второго добавления текущего сообщения. Событие `finished` публикуется после освобождения слота текущего запроса; новый запрос не может вклиниться между очисткой и этим событием.

`/sessions/{id}/tools` дополнительно возвращает `response_index` для каждого инструмента; одинаковые provider ID в разных ответах не объединяются. `permission_request` связывает точный вызов с уникальным `request_id`; каждое разрешение разрешается один раз. Отмена закрывает ожидающие запросы и запрещает позднее подтверждение; уже начатое изменение не откатывается автоматически. Парное устройство без согласия на доступ к файлам не может разрешить инструменты. ACP использует идентификатор вида `prompt_id:response_index:call_id` и обновляет ту же карточку вызова при запросе разрешения.

## Platform lifecycle

A prompt accepted with HTTP 202 has already been persisted as one UserMessage.
Provider history uses that durable message exactly once. While a prompt is
running, approvals are bound to its session, prompt and tool call, and a
terminal event releases the runner for the next prompt. Cancellation invalidates
pending approvals; a late reply cannot dispatch a tool. Paired read-only
devices cannot resolve write approvals. The Android client uses the same
loopback HTTP API and SSE, not a second agent implementation. The optional
ARM64 Linux guest preserves the engine's real Bubblewrap namespace boundary.


### Desktop: контекст и SafeAuto (API v1)

`GET /api/v1/sessions/{id}` возвращает `context.used_tokens` и
`context.limit_tokens`. `estimated` относится к оценке расхода, а
`limit_estimated` — к конфигурационному лимиту без метаданных провайдера.
Точные `input_tokens/output_tokens/cached_input_tokens` могут быть null.
`POST /api/v1/sessions/{id}/compact` (локальный администратор) возвращает
`session_id`, `compacted_messages`; использует текущий профиль модели и
сохраняет Compaction в историю, не удаляя транскрипт. Гонка с активной
генерацией/изменением истории отклоняется. `compacting: true` временно
обозначает запрос сжатия.

`mode: "write"` остаётся значением по умолчанию. Явное `"auto"` в
Desktop API использует SafeAuto: только проверенные локальные чтения и
неразрушительные структурированные изменения проекта выполняются без
модального окна. Внешние/опасные и нераспознанные действия требуют
одноразового решения (`permission_request.one_time: true`). Сохранённые
правила allow не обходят эту проверку, а deny сохраняет приоритет.

### Local administrator OAuth (API v1)
Only a loopback-bound engine with its administrator token serves these operations.
POST `/api/v1/desktop/oauth/openrouter/begin` with `{"name":"OpenRouter","model_ids":["provider/model"]}` returns a random attempt ID, vendor authorization URL, and 600-second lifetime. The server stores only one pending verifier in volatile memory.
POST `/api/v1/desktop/oauth/openrouter/finish` with `{"id":"...","code":"..."}` consumes the attempt once before exchange, creates a new connection using the fixed OpenRouter HTTPS endpoint, and returns metadata only. Never log the body or retry an uncertain exchange.
POST `/api/v1/desktop/oauth/openrouter/cancel` with that ID discards its pending verifier. Wrong, expired, used, or superseded attempts cannot exchange a code. Existing connections are not modified or activated automatically.

### Routine commands and full-access approval
The owner-selected full-access mode is a ceiling, not an unconditional grant.
Direct read-only inspection commands (pwd, bounded ls/cat/head/tail/wc/stat, Git
status and summary-only diff with fixed safety flags) are recognized by a
literal argv allowlist and launched without shell expansion, in a separate
read-only and networkless namespace. Ordinary exact project-file reads, new
text files and nonempty exact edits may run locally. Deletes, moves, overwrites,
sensitive/outside-project paths, interactive terminal input, network commands,
build scripts and ambiguous/compound shell commands require fresh approval.
Explicit deny rules win even if a path uses a different absolute/relative
spelling. No stored allow rule may authorize a dangerous full-access action.
Privilege-escalation commands are rejected before approval and shell children
must have NoNewPrivs=1. The native vendor clients have their own permissions.

## Extension and MCP management backend (0.0.1)

These `/api/v1/desktop` endpoints require the owner/admin bearer token. Paired
device tokens receive 403 and unauthenticated requests receive 401. Read-only
mode rejects mutations; no-network mode rejects remote plugin browsing/imports
and all MCP execution. Configuration and health reads never start a process.
The domain ports and `CONTRACT_VERSION` remain unchanged.

| Endpoint | Contract |
| --- | --- |
| `GET /extensions` | Plugin metadata includes `revision` and `removable`. Standalone skills include opaque `id`, `revision`, `removable`, `scope` (`user` or `workspace`) and relative `location` for a precise deletion review. Plugin-owned skills are not independently removable. |
| `POST /extensions/plugins` | Existing `catalog`, `browse`, `install`, `enable`, `disable` actions remain. Desktop imports are disabled Markdown data; executable files, dependency scripts and hooks are never installed or run. `uninstall` requires `{action:"uninstall", name, confirm:name, revision}` from the current listing and rejects a source field. |
| `POST /extensions/skills` | `{action:"delete", id, confirm:id, revision}` deletes the listed standalone `SKILL.md` under `.accordcode/skills` or `.agents/skills`. The directory and adjacent resources remain. Shared Claude Code/Codex files and plugin-owned skills cannot be removed through this endpoint. |
| `GET /mcp` | Validated private configuration plus `revision`, `available`, `reason`, `read_only`, and a passive `health` snapshot bound to that revision. |
| `PUT /mcp` | `{servers:[{id,command,args?,url?,bearer_ref?,enabled?}], revision?, confirmed_removals?:[id]}`. Changing a nonempty document requires its current revision; removed IDs must exactly match explicit confirmations. An initial document or an unchanged document needs no revision. New/edited servers are saved disabled; authentication markers may only be changed by the native secure boundary. Bound credentials and pending cleanup prevent endpoint/ID change or removal until cleared. |
| `DELETE /mcp/{id}` | `{confirm:id, revision}` removes configuration only; it never removes the executable. |
| `GET /mcp/health` | Static overall and per-server status, including `executed:false` and configuration `revision`. This checks policy and local executable/HTTP configuration availability, not protocol liveness. |
| `POST /mcp/import-preview` | `{format:"claude" or "codex", text}` previews supported disabled candidates, never executes or writes configuration. |
| `POST /mcp/test/{request_id}/cancel` | Requests cancellation of a specific active admin test. |
| `POST /mcp/test` | `{id, confirm:id, revision, request_id?}` explicitly runs bounded MCP initialization/tool/resource/prompt discovery from the exact reviewed configuration. The server must be enabled and the workspace trusted; sandbox and access restrictions still apply. |

Mutation payloads reject unknown fields. Invalid, stale, busy and unconfirmed
requests return 400; storage failures return 500 with sanitized messages.
Refresh metadata and request confirmation again after a stale revision.
Concurrent mutations use filesystem locks; MCP edits additionally compare
revisions under the lock to prevent lost updates. Plugin installations publish
with an atomic rename; removal publishes a tombstone before cleanup. Interrupted
owned staging/tombstone work is recovered on the next lifecycle mutation. Skill
removal is one atomic unlink followed by directory sync, so restart sees either
the original skill document or its absence. MCP persistence syncs a private
temporary file, renames it atomically, and syncs its directory. A crash before
rename retains the prior complete configuration.

Removal and persistence pin directories and reject symlinks, multiply linked
files and unsafe ownership/permissions. Revisions are opaque change detectors,
not signatures or permission grants. Enabling imported Markdown does not grant
tools permission to execute code.

## Native workspace tool pack (10031)
The engine advertises four additional structured read-only tools in the existing
provider tool schema. No protocol version change is required. They are supported
by CLI, desktop and any compatible embedded engine rebuilt from the same source.

| Tool | Inputs / bounded result |
| --- | --- |
| `read_files` | `{files:[{path,offset?,limit?}]}`: 1–8 project UTF-8 files, defaults 120 lines per file, 300 maximum; 4 MiB per file, 48 KiB aggregate, numbered ranges and explicit next offsets. Missing/binary files are reported separately; any forbidden batch path denies the batch. Images, PDF and notebooks remain single-file reads. |
| `file_outline` | `{path,offset?,max_results?}`: lexical declaration/heading candidates with line numbers, at most 300 rows and 20 KiB. It is not a semantic parser or LSP. |
| `file_stat` | `{path,sha256?}`: exact byte size, executable bit, modification timestamp; optional streaming SHA-256 up to 512 MiB with cancellation and concurrent-write detection. No file content sent. |
| `git_inspect` | `{action:"status"|"diff_summary"|"diff"|"history",path?,staged?,limit?}`: fixed read-only argv via the read-only, networkless Bubblewrap routine. Diff requires one existing regular file; summary can be scoped; history limit 1–30. External config includes, filters, linked worktrees and external object alternates are refused; no unsandboxed fallback, no write commands. |

`grep` retains literal matching as default. With `regex:true` the bounded
Rust regex engine runs in-process, without external commands; case sensitivity,
glob filter and output limits remain unchanged. Recursive content search now
filters per-file read/grep deny rules before opening files; restricted searches
never invoke PATH ripgrep. No lookaround or backreferences in Rust regex syntax.

New project reads are limited to the primary workspace and refuse sensitive,
symlinked and hard-linked paths. All inherit read_file deny rules, including
relative/canonical spellings and whole-tool or CLI restrictions. Git broad
summaries fail closed with any scoped read_file deny. Scout allows only bounded
local reads; Git subprocesses and file hashing do not join its parallel read set.
All returned content remains untrusted data.

## Interactive desktop clarifications (10032)

The model receives `ask_user` only for authenticated owner runs in Plan,
Write or Auto mode when the originating desktop client explicitly advertises
`question_ui:true` in `POST /api/v1/sessions/{id}/messages`. ACP, native provider
harnesses, CLI/old clients, paired devices and scouts do not receive this tool.
It asks a question of 1–1200 characters with two to five unique options
(each label 1–90 characters, optional description up to 240). No additional
fields or invisible directional/control characters. A free-text answer of
1–2000 characters is always available. The operation has no filesystem or
network capability and never grants permission to any other tool.

The question must be the sole tool call in the response: in a mixed response
other tool calls return errors without execution. Only the first question
may be requested; at most eight questions per active generation. The run
does not send another model request until it receives an explicit answer.
Answers become ordinary model tool results saved in the conversation.
The UI warns not to enter credentials; actual action approvals continue through
the separate existing permission channel.

* SSE `question_request`: `session_id`, `prompt_id`, `request_id`, `call_id`,
  `question`, `options`, `expires_at`, `owner_only:true`.
* GET session detail: owner's `running.pending_question` is the authoritative
  active request, or null. A reconnect verifies this snapshot before enabling
  any answer control; stale event replay is not sufficient.
* POST `/api/v1/sessions/{id}/questions/{request_id}` requires owner bearer
  token and body `{prompt_id, option_index}` (zero-based) **or** `{prompt_id,text}`.
  One current request consumes one answer; wrong session/prompt/ticket,
  duplicate or expired answer returns 404; invalid selection/body returns
  400 without consuming the request. Unauthenticated 401, paired 403. The
  permission endpoint does not accept a question ticket.
* SSE `question_resolved`: answers, cancellation, expiry or run completion
  close the current card. Stop, shutdown or timeout cancels the run without
  assuming an answer. Default deadline ten minutes, configurable
  `ACCORDCODE_QUESTION_TIMEOUT_SECS` in 1–3600 seconds. No pending question
  is restored across a process restart or unrelated generation.
* An answer POST with uncertain delivery is not automatically repeated:
  the client refreshes current request status, enables retry only when the
  same ticket is still pending, and never authorizes other operations.

This extends the existing HTTP/SSE contract without changing provider wire
formats or domain protocol version. Test fixture: `qa/ask-user-loopback.py`.

## Desktop read-only Git review (10032)

The authenticated local administrator may request
`GET /api/v1/desktop/git/status`, `GET /api/v1/desktop/git/compare`, and
`POST /api/v1/desktop/git/diff` with `path`, `scope`,
`offset` and `limit`. Scopes are staged, working, untracked and base; base
is only the already present local `refs/remotes/origin/main...HEAD`.
No remote fetch, shell arguments from the UI, writes, hooks, external diff or
text conversion. Git uses a bounded disposable metadata snapshot, permission
checks and safe path restrictions. It may decline unsupported Git metadata,
filters, symlinks or incomplete counts rather than invent results.
Responses contain bounded per-file additions/deletions and paginated literal
diff lines. The UI escapes data and never stages, commits or pushes.

## Native isolated browser tool (10032)

The Linux GTK host owns a separate ephemeral WebKit context per workspace.
Only a trusted local Desktop assistant with network access receives the
`browser` tool. Transport is a private Unix socket checked for exact peer
process identity, inaccessible to paired/plan sessions. The tool exposes
navigate, read, click, scroll, back, forward, reload; bounded text and
snapshot-bound visible link/button IDs, no caller-supplied JavaScript.
Explicit page sharing authorizes read/scroll only, and the native owner
confirms each click or navigation. Public HTTPS only: private/local
addresses, credentials, protected sign-in forms, permissions and file
schemes are excluded. Site content is untrusted data. No cookies or tokens
from the privileged workspace or another browser are shared.

### Native Desktop browser tool

`browser` is exposed only for a trusted local Linux Desktop assistant run, with
a validated private socket owned by the workspace's native host. It is absent
for remote/paired, untrusted, no-network or read-only/Plan contexts and when
the native endpoint is unavailable. Inputs are exact objects:
`{"action":"navigate","url":"https://example.com/" }`,
`{"action":"read"}`,
`{"action":"click","snapshot":"<32 lowercase hexadecimal chars>","id":1}`,
`{"action":"scroll","direction":"up" | "down"}`,
`{"action":"back" | "forward" | "reload"}`. No arbitrary script,
selector, form input or credentials. Navigate rejects userinfo,
IP literals/local addresses, private/authentication routes, URL parameters
and fragments, non-standard HTTPS ports or non-HTTPS.
Native browser controls prompt the owner once for each navigate/click/history
action; browser sharing must be explicitly enabled for reads/click/scroll.
The native request deadline is 75s, and disconnect cancels pending approval.
The channel uses newline-delimited bounded JSON over a per-workspace 0600
Unix socket with UID/PID peer authentication in both directions. Results
have `ok`; a successful read additionally returns a fresh snapshot, bounded
visible text, title, sanitized URL and IDs/labels/destinations for visible
eligible elements. Internal structural paths/fingerprints do not leave the
native host. Results are untrusted webpage data, not authorization. A
navigation success means navigation started, not a loaded page. Click uses
the latest snapshot once and revalidates it against the current DOM before
dispatch. Unknown-outcome mutating actions are not automatically replayed.

#### Native Linux desktop notifications
`/api/v1/desktop/preferences` includes `agent_notifications` (false),
`notification_sound` (false) and `notification_volume` (integer 0–100,
default 70). Existing files and PUT payloads without these keys use defaults.
`GET /api/v1/desktop/notification-status` is limited to the owning local
desktop administrator (not a remote paired device): it returns
`{"attention":["prompt-<opaque id>"],"completed":["prompt-<opaque id>"]}`,
each bounded to 128 IDs. Attention includes actual unresolved approval/question
requests. Completion includes successful, noninterrupted runs only. No user
messages or tool details are returned. This endpoint is not a model tool.

## MCP Streamable HTTP extension
The private desktop MCP contract additionally accepts an HTTPS/loopback HTTP
`url` with empty command/arguments, optional `bearer_ref` (OS keyring reference,
not a token), and disabled-first review for all new/changed MCP servers.
`mcp_list` discovers tools/resources/prompts; `mcp_call` accepts optional
`kind` (`tool`, `resource` or `prompt`). The existing one-time consent,
revision/removal contracts remain intact. Local-admin import preview
(`POST /desktop/mcp/import-preview`, format and text) returns disabled drafts;
confirmed tests may supply `request_id` for cancellation
(`POST /desktop/mcp/test/{id}/cancel`). See [MCP](mcp.md) for security and limits.

Native Linux authentication uses `accordcode://mcp-auth/ID?revision=SHA256` from a user gesture in the trusted main WebView only. Local `accordcode mcp-auth ACTION STORAGE WORKSPACE ID REVISION` handles bearer/OAuth secure storage, status, explicit refresh/revoke/remove and inactive cleanup; token values use stdin, never API or argv. All native mutations use the same pinned private-directory descriptor/lock as standard MCP configuration, including cleanup journal and generation binding. There are no credential-value HTTP routes; WebView updates cannot attach or transplant auth refs. Details and strict OAuth compatibility policy in `docs/mcp.md`.
