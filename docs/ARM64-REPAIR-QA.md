# Проверка Repair: существующая Debian ARM64 на том же диске

## Запуск на Linux

Требуются Python 3.8+, JDK с javac/java, qemu-system-aarch64 и qemu-img (проверено на QEMU 10.0.13), AAVMF для ARM64 и образ Debian из android-linux/guest/runtime-manifest.json. Из корня изменённого репозитория:

```sh
python3 tests/platform/arm64_repair_smoke.py --repo . \
  --image "$DEBIAN_QCOW2" --firmware "$AAVMF_CODE_FD"
```

При установке QEMU вне PATH добавьте --qemu-system, --qemu-img и --qemu-data. Если исходный git-коммит 2f97c99792d6e92880daa39552f9c4dc77b1bc52 отсутствует в клоне, передайте его android-linux/guest/user-data через --original-user-data. Скрипт не скачивает ничего и проверяет размер и SHA-512 образа согласно манифесту. --keep сохраняет временный каталог диагностики.

## Что именно проверено

Оригинальный CIDATA writer создаёт две seed с **одинаковым instance-id**. Первый старт использует старый user-data, второй — новый. Меняется только seed, qcow2-оверлей остаётся прежним, базовый образ не меняется. Для отличия версий bootcmd добавлена одна строка диагностической метки. Вместо production provision.sh используется тестовый worker, который на первом старте создаёт файл в гостевой домашней директории, а на втором проверяет его содержимое, прежний instance-id и тип именованного устройства. Каждый старт завершается штатным poweroff.

Параметры: virt,gic-version=2; tcg,thread=multi,split-wx=on; cortex-a72; 2 vCPU; RAM 1024 MiB; -bios AAVMF; virtio-blk для root и read-only CIDATA; virtio-net с restrict=on; virtio-serial c портом accordcode.bootstrap, chardev file (здесь только guest→host); PL011 -serial stdio. Полный argv в скрипте. Нет прямого -kernel или -append.

Результат двух загрузок: 42,1 с и 32,8 с; обе завершились с кодом 0. Первая выполнила старый bootcmd, вторая — новый, дошла до mount-seed, файл сохранился, instance-id совпал. Время измерено до завершения QEMU, а не скорость Android.

**Не проверяет:** запуск Android APK на HyperOS, реальные Bionic/QEMU-библиотеки, host Repair bootstrap UI, упаковку/установку рабочего AccordCode engine, выдачу credentials и аутентифицированный health-check, аварийное отключение телефона. Вывод не является доказательством конкретной причины зависания на реальном устройстве.

## Production bootstrap qualification

The production-path fixture is separate from the synthetic marker/echo and
same-instance seed-repair fixtures. It builds the exact CIDATA seed with the
Android Java writer, verifies all 106 pinned Debian packages and the archived
ARM64 image, uses the freshly cross-built engine, and runs the real
`provision.sh` and `bootstrap.py`. The host uses a FIFO only where AF_UNIX
is unavailable and a loopback QMP connection; Slirp's outbound connectivity
is restricted. Credentials are fixture-only and kept in memory.

On QEMU 10.0.13 AArch64 TCG (no KVM, Cortex-A72, 2 vCPU, 2048 MiB), the
first boot reached the authenticated API after 103.3 seconds, including actual
offline APT installation. After graceful shutdown, a second boot on the
same qcow2 and CIDATA reached running after 33.5 seconds. A fixture-only
connection and session created on the first boot were present on the second;
unauthenticated access to the admin endpoint returned 401 on both boots.
Both graceful poweroffs exited successfully. Timing is for this host, not a
prediction for Android. This test uses no real provider, keyring credentials
or external network.

To reproduce with the corresponding archived Debian image, verified package
files and matching AArch64 binary:

```sh
python3 tests/platform/arm64_production_guest_qa.py \
  --image /path/to/debian-arm64.qcow2 \
  --packages /path/to/pinned-debs \
  --engine /path/to/accordcode-linux-aarch64 \
  --firmware /path/to/AAVMF_CODE.fd \
  --qemu-data /usr/share/qemu \
  --output-dir /path/to/qa-evidence
```

Provide `--java`, `--javac`, `--qemu` and `--qemu-img` if not on PATH.
The portable harness creates a fresh fixture directory; it never changes the
backing image or an existing Android disk. The production test qualifies the
Linux guest and protocol; it does not qualify Android's native QEMU/Bionic
process, the in-app Repair button, battery policy, or a physical One UI or
HyperOS installation. On real Android use the isolated QA package before
any release signing or migration.

The optional `--repair-helper` mode also passed on the same fixture setup.
It deliberately changed only a comment in the seed's bootstrap helper,
preserving the qcow2, instance ID and actual engine hash. First production
boot reached running in 100.1 s. The new seed was atomically installed,
the prior service's stale ready at 30.7 s was ignored (no credentials
sent), the new bootstrap hash was attested at 34.9 s, and running at
37.3 s. The saved fixture connection/session remained accessible with
authentication, and both shutdowns succeeded. This validates the guest
same-engine repair path and host attestation semantics, not the physical
Android host's Repair button.
