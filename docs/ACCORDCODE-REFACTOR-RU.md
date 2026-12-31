# AccordCode 0.0.1 — рефакторинг Linux Desktop/CLI и Debian ARM64

Ветка-основание: `release/single-agent-0.0.1`, коммит `2f97c99792d6e92880daa39552f9c4dc77b1bc52`. Версия 0.0.1 и отключённый Council сохраняются. Это патч исходного кода, а не новый публичный релиз. APK на HyperOS не заменён.

## Карта изменений

| Подсистема | Основные исходники |
|---|---|
| Shell, окружение, PTY | `crates/cli/src/shell_env.rs`, `shell_terminal.rs`, `tools.rs`, `main.rs`, `agent.rs`, `session.rs`, `platform/{runner,server}.rs`, `desktop/desktop.py` |
| Read/edit/write/search/list/web/tasks | `crates/cli/src/tools.rs`, `file_search.rs`, `web_fetch.rs`, `agent.rs`, `platform/acp.rs`, `crates/cli/Cargo.toml`, `Cargo.lock` |
| Environment Context | `crates/cli/src/agent/linux_environment.rs`, `agent.rs`, `docs/linux-environment-context.md` |
| Context, slash commands, Auto | `crates/cli/src/{agent,session,tui,terminal,commands}.rs`, `platform/{runner,server}.rs`, `web/{app.js,index.html,language.js}` |
| Android / Debian | `android/app/src/main/java/su/accordcode/work/` (VM configuration, boot/handshake, diagnostics, memory policy), `android-linux/guest/` и синхронные APK assets в `android/app/src/main/assets/embedded-guest/` |
| Проверка | `crates/cli/tests/core_loopback.rs`, `tests/platform/test_refactor_contract.py`, `tests/platform/test_context_auto.py`, Java/Python guest tests, два QEMU TCG fixture |

Точный список файлов и все изменения содержатся в итоговом git-патче; архив содержит исходники целиком, включая новые модули. Не заменяйте только один файл tools.rs: изменились интерфейсы, реестр и зависимости.

## Как применить на Arch Linux

Не сбрасывайте текущую рабочую директорию, не трогайте историю/ключи/данные. В существующем клоне:

```sh
git fetch origin release/single-agent-0.0.1
git worktree add -b refactor/linux-guest-0.0.1 ../accordcode-refactor 2f97c99792d6e92880daa39552f9c4dc77b1bc52
cd ../accordcode-refactor
git apply --check /путь/AccordCode-0.0.1-refactor.patch
git apply --index /путь/AccordCode-0.0.1-refactor.patch
cargo test --locked --workspace --no-fail-fast
cargo build --release --locked -p accordcode
git commit -m "Refactor Linux tools, desktop Auto and ARM64 guest startup"
```

Если уже установленная локальная ветка ушла вперёд, примените изменения в отдельной worktree от точного основания и затем перенесите коммит в свою ветку с проверкой конфликтов. Не используйте принудительный reset или удаление старых релизов.

После успешных тестов, из чистой worktree (коммит уже создан), закройте старый desktop, в том числе tray, и используйте существующий установщик:

```sh
bash scripts/install.sh --source "$PWD"
~/.local/bin/accordcode --version
~/.local/bin/accordcode-desktop --version
```

На Arch нужны обычные зависимости проекта: Rust согласно rust-toolchain.toml, Bubblewrap, util-linux (script), Git, Python, GTK3/WebKit2, libsecret и работающий Secret Service для Desktop. rg ускоряет поиск, но есть fallback. При установленном через pacman приложении следуйте его менеджеру пакетов; установщик не должен по умолчанию заменять системную установку. Команды совместимы с Fish.

## Терминал и SSH

Профиль login+interactive загружается ограниченно по времени, значения разбираются как NUL-разделённые записи. Только нужные переменные, без пересылки API-ключей в prompt. Алиасы и shell-функции не являются переменными окружения и не копируются как исполняемые строки. В явно открытой интерактивной сессии используйте подходящий shell. Для закрытой sandbox-области сохраняются ограничения файлов и сети. SSH-agent предоставляется локальному владельцу при явном включении доступа к нему; private keys не нужно переносить или вводить в чат. Установка/разблокировка ключа в настоящем SSH-агенте и доверие host key остаются нормальными действиями OpenSSH.

PTY предоставляет объединённый терминальный поток (это свойство TTY), интерактивный ввод/чтение и длительную жизнь сессии. Для раздельных stdout/stderr используйте `tty:false`. Сессия привязана к чату, каталогу и политике доступа, а не является общим терминалом всех сопряжённых устройств. Запустите безопасную проверку:

- обычная команда: `printf 'probe\n'`, `command -v ssh`, `test -t 1`;
- в интерактивном терминале проверьте read/write/status/wait/cancel, затем откройте настоящий SSH только к своему известному серверу;
- пользуйтесь стандартным подтверждением host key и локальным разблокированным agent — никаких паролей/ключей в tool inputs;
- Stop/Esc должен завершить активный процесс, живую сессию закрывайте штатным cancel. До принятия готовности проверяйте, что после остановки не остались дочерние процессы.

В Desktop Confirm edits по умолчанию; Auto включается для сеанса явно, пропускает безопасные структурированные чтения и локальные изменения, но не произвольные команды shell, SSH/сеть, destructive delete и опасные права. Это не безлимитный full access. Старая история не удаляется при /new. /compact создаёт сокращённый текущий контекст, прежний транскрипт остаётся доступен. Точный счётчик использует измерения провайдера, оценочные значения помечены знаком ~. Длинный вывод получает приватный лог с ограничением размера для защиты диска и контекста.

## Android

Нужны полный Android SDK 35 + build-tools, pinned native QEMU/firmware и guest engine для реальной поставки, затем подпись тем же ключом именно текущего AccordCode Agent 0.0.1. Не удаляйте существующую установку и private qcow2. Сборка без native payload может компилироваться, но это не рабочая embedded Linux сборка для телефона.

`GUEST_WAIT` — ожидание собственного протокола `accordcode.bootstrap` через virtio serial; это не отсутствие qemu-guest-agent. UEFI/GRUB загружает ядро из qcow2, поэтому QEMU `-append` без отдельного kernel/initrd неприменим. Консоль PL011 уже привязана к `-serial stdio`. Новый совместимый профиль TCG (2 vCPU, Cortex-A72/GICv2, явный multi-thread TCG, безопасно выбранная RAM) и диагностические стадии позволяют отличать загрузку, устройство, mount-seed, provisioning и authenticated Ready. Диск и проекты при Repair должны сохраниться. Не подменяйте старый диск новым и не увеличивайте таймаут бесконечно.

Тест физического телефона обязателен: холодный запуск, повторный запуск, Repair старой VM, сохранение заранее созданного проекта, authenticated health, Stop, затем запуск снова. См. `docs/ARM64-REPAIR-QA.md`, `docs/qa/linux-android-baseline-ru.md` и итоговый отчёт.
