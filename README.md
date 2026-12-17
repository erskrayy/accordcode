# AccordCode

Личный локальный Rust-проект с отдельно установленным настоящим Claude Code. Реализованы подключения с Secret Service, три нормализованных ModelTransport, локальный native Anthropic gateway и запуск Claude из CLI. Native Messages → OpenAI явно Unsupported; Council реализован как Rust-библиотека. Интерфейс Council и mod ещё предстоят.

AccordCode — самостоятельный проект. Исходный OpenCode и отдельно устанавливаемый Claude Code не входят в workspace. Собственный код публикуется с сохранением всех прав. Cargo-пакеты не публикуются в crates.io.

```sh
cargo check --workspace --all-targets --locked --offline
cargo test -p accordcode-connections -p accordcode-domain --locked --offline
cargo test -p accordcode-gateway --locked --offline
cargo test -p accordcode-claude-bridge --locked --offline
cargo run -p accordcode --locked --offline -- --version
```

Объявленный MSRV — Rust 1.89 (стандартная файловая блокировка), edition 2024; локальная проверка использует установленную 1.99.1. На 1.89 пока не проверялось. Зависимости закреплены точно в Cargo.toml и Cargo.lock.

Linux storage: `FileConnectionStore::open(directory, SecretToolStore::default())`; выделенный каталог mode 0700, metadata mode 0600, секреты — только OS Secret Service через `/usr/bin/secret-tool`. Открытого fallback нет. Проверки используют fake SecretStore и mock helper, настоящий vault CRUD ещё не принимался. До отдельной приёмки реальные ключи не вводить. Подробные операции, блокировки активных задач и восстановление журнала — в contracts.

Контракты и пути дальнейшей работы: [docs/contracts.md](docs/contracts.md). Граница Claude: [docs/claude-integration.md](docs/claude-integration.md). Происхождение файлов: [docs/source-inventory.md](docs/source-inventory.md). Секреты и клиентские сессии в Git не добавлять.

Transport: `HttpModelTransport::new(Arc<FileConnectionStore<S>>)` реализует domain `ModelTransport`, требует Tokio runtime с I/O/time и `S: SecretStore + 'static`. Проверки используют только fake vault, фиктивные ключи и loopback HTTP. Реальные API не вызывались; правила SSE, отмены, retry и ограничений — в contracts.

Запуск с существующим подключением: `accordcode claude <storage-directory> <connection-id> [-- <Claude arguments>]`. Gateway слушает только 127.0.0.1 со случайным портом, upstream берёт из ConnectionId и vault; ключа в аргументах нет. Claude получает временные настройки процесса и родной терминал; его установка и глобальные файлы не меняются. Upstream должен поддерживать native Claude fields/betas/tools/thinking; полной совместимости любых моделей нет. Детали, opt-in probe без платных API и live smoke — в docs/claude-integration.md.

Клиентские профили, поддерживаемые протоколы и ограничения описаны в [матрице совместимости](docs/compatibility.md).
