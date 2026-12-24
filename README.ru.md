<p align="center">
  <img src="docs/assets/banner.jpg" alt="VelaOS — Операционная система x86-64 на Rust с нуля" width="100%" />
</p>

<h1 align="center">VelaOS</h1>

<p align="center">
  <strong>Независимая операционная система x86-64, написанная с нуля на Rust.</strong><br />
  UEFI-загрузчик · Вытесняющее ядро и SMP · Композитор Tide · Сетевой стек, хранилище и база Ring 3.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-0e639c?style=flat-square" alt="Лицензия: GPL-3.0-only" /></a>
  <img src="https://img.shields.io/badge/arch-x86__64%20UEFI-111a24?style=flat-square&logo=rust&logoColor=white" alt="Архитектура: x86_64 UEFI" />
  <img src="https://img.shields.io/badge/rust-no__std%20core-b7410e?style=flat-square&logo=rust&logoColor=white" alt="Rust no_std" />
  <img src="https://img.shields.io/badge/status-ранний%20прототип-2b98d1?style=flat-square" alt="Статус: ранний прототип" />
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/DCO-Signed--off--by-157347?style=flat-square" alt="DCO Signed-off-by" /></a>
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>Русский</strong>
</p>

<p align="center">
  <a href="#визуальный-обзор">Скриншоты</a> ·
  <a href="#архитектура">Архитектура</a> ·
  <a href="#что-уже-реализовано">Возможности</a> ·
  <a href="#быстрый-старт">Быстрый старт</a> ·
  <a href="#структура-репозитория">Структура</a> ·
  <a href="#дорожная-карта-и-ограничения">Дорожная карта</a> ·
  <a href="#участие-и-безопасность">Участие</a>
</p>

---

**VelaOS** — независимая операционная система для архитектуры **x86-64**, разрабатываемая с нуля на **Rust**. Она загружается через **UEFI**, запускает собственное ядро, менеджер памяти и планировщик, а также включает собственный композитор с RAM-буфером, графическую оболочку **Tide**, встроенные приложения, модели файловых систем, сетевой стек TCP/IP + HTTPS и воспроизводимый конвейер тестирования в QEMU/OVMF.

> [!NOTE]
> **Статус проекта и именование.** VelaOS — исследовательский и инженерный прототип, а не готовая ОС для повседневной работы. Интерфейсы ядра, форматы на диске и артефакты сборки могут меняться без предупреждения; гарантии стабильности и безопасности не предоставляются. В кодовой базе для преемственности сохраняются имена крейтов `rustos-*` и отдельные метки `RustOS`; публичное имя проекта и репозитория — **VelaOS**.

---

## Визуальный обзор

<p align="center">
  <img src="docs/assets/desktop-tide.jpg" alt="Рабочий стол VelaOS Tide — Файлы и Терминал" width="96%" />
  <br />
  <sub><em>Превью рабочего стола Tide — светлые обои рассвета, тёмная панель задач, файловый менеджер Files и терминал (<code>rustos&gt;</code>).</em></sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/apps-showcase.jpg" alt="Встроенные приложения VelaOS — Диспетчер задач, Редактор и Свойства системы" width="100%" />
      <br />
      <strong>Встроенные приложения</strong><br />
      <sub>Карточки телеметрии в Task Manager, текстовый редактор Notes и окно System Properties с единой сеткой отступов 16 px.</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/high-contrast-preview.svg" alt="Высококонтрастный режим VelaOS — WCAG AAA" width="100%" />
      <br />
      <strong>Высококонтрастный режим</strong><br />
      <sub>Палитра WCAG 2.1 AAA (контраст ≥ 7.80:1), рамки 2 px, чёткий фокус 3 px и честные состояния недоступных устройств.</sub>
    </td>
  </tr>
</table>

<sub><em>Примечание: иллюстрации выше демонстрируют дизайн-систему Tide и палитру High Contrast. Живой рабочий стол в QEMU/OVMF запускается командой <code>./vm/run-rustos-vm.sh image</code>.</em></sub>

---

## Архитектура

```mermaid
flowchart TB
    subgraph Boot["Цепочка загрузки UEFI"]
        BN["boot-next / rustos-boot"] --> KV3["kernel-v3 (Единое UEFI-ядро)"]
    end

    subgraph Core["Ядро и CPU"]
        KV3 --> MM["kernel-v3/memory-core · 4-уровневый пейджинг (NX / W^X) · Аллокаторы"]
        KV3 --> CPU["cpu · GDT / TSS / IDT · PIC / PIT · Запуск SMP AP"]
        KV3 --> VM["process-vm · elf-user (ELF64) · user-abi / userland · ramfs"]
    end

    subgraph Subsystems["Драйверы, диски и сеть"]
        DRV["drivers · PS/2 · virtio-input · USB xHCI · Intel HDA"]
        STG["storage · AHCI/SATA · FAT32 (RO) · home.img · exchange.img"]
        NET["net-device (e1000) · net-stack (ARP/IPv4/DHCP/DNS/TCP) · web-client (HTTPS)"]
    end

    subgraph Desktop["Оболочка Tide и приложения (gui / browser)"]
        COMP["Композитор с RAM-буфером · Dirty Rects · Дизайн-токены и High Contrast"]
        WM["Оконный менеджер · Панель задач · Меню Пуск · Трей"]
        APPS["Terminal · Files · Editor · Settings · Tasks · Devices · Properties · Exchange · Vela Browser"]
        COMP --> WM --> APPS
    end

    Core --> Subsystems
    Subsystems --> Desktop
```

Подробности архитектурной границы системных вызовов и виртуальной памяти описаны в [`SYSCALL-ARCH.md`](SYSCALL-ARCH.md).

---

## Что уже реализовано

| Подсистема | Основные возможности |
| :--- | :--- |
| **Загрузка UEFI** | Менеджер загрузки на Rust (`boot-next`), единое UEFI-ядро (`kernel-v3`), пути перезагрузки/выключения и автоматическая сборка ESP/дисковых образов. |
| **Фундамент ядра** | Выход из UEFI Boot Services, разбор карты памяти, фрейм-аллокатор и куча, 4-уровневый пейджинг с NX/W^X, GDT/TSS/IDT, обработка исключений, PIC/PIT и вытесняющие потоки ядра на BSP. |
| **Запуск SMP** | Обнаружение ACPI/MADT, xAPIC/x2APIC, трамплин AP в нижней памяти (real → protected → long mode), per-AP GDT/TSS/IDT/стеки, INIT/SIPI, IPI-пробуждение и ограниченные очереди задач AP. Проверено в QEMU/KVM с `-smp 2` и `-smp 4`. |
| **База Ring 3 и ELF64** | Разделение user/supervisor-страниц, guard-страницы, вход `int 0x80`, диспетчер системных вызовов, слой VMA (`process-vm`) и валидатор/загрузчик статических ELF64 `ET_EXEC`/`ET_DYN` (`elf-user`). |
| **Оболочка Tide и доступность** | Целочисленный композитор с RAM-буфером и dirty rectangles, оконный менеджер (фокус, z-order, перетаскивание, ресайз, сворачивание/максимизация), темы Dark / Light / **High Contrast (WCAG AAA)**, единые токены отступов/фокуса/состояний, панель задач, Start-лаунчер, поповер трея и режимы `800×600` / `1280×800` / `1600×900` / `1920×1080` через Bochs VBE. |
| **Встроенные приложения** | **Terminal**, **Files**, **Notes Editor**, **System Settings**, **Device Registry**, **System Properties**, **Task Manager**, **Exchange**, **Viewer**, **About / Clock** и **Vela Browser** (лёгкий структурированный HTML/HTTPS-браузер). |
| **Ввод и устройства** | PS/2-клавиатура и мышь (IRQ12), `virtio-tablet`, USB xHCI HID и ограниченные очереди событий ввода. |
| **Хранилище и обмен** | Доступ к дискам AHCI/SATA, чтение загрузочного FAT32, постоянный образ `home.img` (128 объектов / лимит 48 KiB) и том обмена `exchange.img` на 32 MiB с CRC32-контрольными точками и SHA-256 импортом с хоста. |
| **Сеть** | `e1000` Ethernet, ARP, IPv4, DHCP, DNS, UDP, ICMP echo, TCP, HTTP/1.1 и HTTPS через `rustls` / WebPKI с сохранением загрузок в Exchange. |
| **Звук, захват и Wi-Fi** | Вывод через Intel HDA и виртуальные/selftest пути захвата; экспериментальный UVC; Wi-Fi честно обозначен как виртуальная модель/selftest, а не реальный радиодрайвер. |
| **Ограниченный слой PE32+** | Вторичный экспериментальный загрузчик x86-64 PE32+ и компактное подмножество консольных Win32 API для фикстур Ring 3 (`demo.exe`, `native.exe`, `handles.exe`, `clock.exe`). Массовые программы Windows и установщики вне области задач. |
| **Сборка и QA** | Последовательные host-тесты, сборка образов UEFI, headless SMP-проверки в QEMU, контроль хешей артефактов и единая точка входа `tools/rebuild-rustos.sh`. |

---

## Быстрый старт

### Требования

- **Linux x86-64** с Bash и стандартными утилитами
- **Стабильный Rust** (проверено на Rust `1.98.1`) и `rustup` с целью UEFI:
  ```sh
  rustup target add x86_64-unknown-uefi
  ```
- `git`, `python3`, `qemu-system-x86_64`, прошивка OVMF (например, `/usr/share/ovmf/OVMF.fd`), KVM (рекомендуется) или `tcg`
- Опционально: `sgdisk`, `dosfstools` (`fsck.vfat`) и `shellcheck`

### Сборка и запуск

Выполняйте команды из корня репозитория. Конвейер автоматически ограничивает параллельность (`CARGO_BUILD_JOBS=2`, `nice -n 10`), проверяет свободную ОЗУ и не допускает одновременных тяжёлых сборок или нескольких QEMU-инстансов.

```sh
# 1. Собрать UEFI-ядро kernel-v3 и перепаковать официальные образы
./tools/rebuild-rustos.sh --quick

# 2. Запустить рабочий стол Tide в QEMU/OVMF
./vm/run-rustos-vm.sh image
```

> [!TIP]
> Без KVM используйте `RUSTOS_ACCEL=tcg`, а для консольного режима без окна — `--headless`. Подробные опции описаны в [`vm/README.md`](vm/README.md).

<details>
<summary><strong>Прогрев оффлайн-кэша Cargo и прямая сборка ядра</strong></summary>

Для первой сборки нужен доступ к crates.io, чтобы заполнить локальный кэш для последующих воспроизводимых запусков с `--offline`:

```sh
cargo fetch --manifest-path kernel-v3/Cargo.toml

# Чтобы запускать оффлайн также все host-тесты:
for manifest in $(find . -name Cargo.toml -not -path '*/target/*' | sort); do
  cargo fetch --manifest-path "$manifest" || exit 1
done
```

Прямая сборка без обёртки:

```sh
cd kernel-v3
rustup target add x86_64-unknown-uefi
CARGO_BUILD_JOBS=2 nice -n 10 cargo build --release \
  --target x86_64-unknown-uefi --features uefi,gui
```

Результат: `kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi`.

</details>

<details>
<summary><strong>Полный QA-конвейер и отдельные наборы тестов</strong></summary>

```sh
./tools/rebuild-rustos.sh --tests   # последовательные host-тесты
./tools/rebuild-rustos.sh --qemu    # headless SMP-тест в QEMU
./tools/rebuild-rustos.sh --full    # тесты -> сборка/упаковка -> QEMU
./tools/check-rustos-artifacts.sh   # проверка хешей, манифеста и EFI

# Примеры флагов QEMU:
./tools/rebuild-rustos.sh --qemu --smp 4 --net e1000 --timeout 30
./tools/rebuild-rustos.sh --qemu --accel tcg
```

Отдельные крейты:

```sh
cargo test --manifest-path cpu/Cargo.toml
cargo test --manifest-path drivers/Cargo.toml
cargo test --manifest-path net-stack/Cargo.toml
cargo test --manifest-path gui/Cargo.toml --all-targets
cargo test --manifest-path browser/Cargo.toml
cargo test --manifest-path web-client/Cargo.toml
cargo test --manifest-path kernel-v3/Cargo.toml --test paging
cargo test --manifest-path kernel-v3/Cargo.toml --test smp
```

</details>

---

## Структура репозитория

| Область | Каталоги | Назначение |
| :--- | :--- | :--- |
| **Ядро и загрузка** | `kernel-v3/`, `boot-next/`, `rustos-boot/`, `fixtures/` | Единое UEFI-ядро, загрузчик, fallback и тестовые payloads |
| **CPU и память** | `cpu/`, `process-vm/`, `elf-user/`, `user-abi/`, `userland/`, `ramfs/` | GDT/TSS/IDT, пейджинг, база SMP, Ring 3, ELF64, userland ABI и RW RAM-ФС |
| **Рабочий стол и GUI** | `gui/`, `console/`, `type/`, `viewer/`, `text-editor/`, `clipboard/` | Композитор, оконный менеджер, темы Tide и High Contrast, шрифты, виджеты |
| **Драйверы** | `drivers/`, `virtio-input/`, `usb/`, `audio/`, `capture/`, `wifi/` | Реестр драйверов, очереди ввода, HID, HDA, захват и модель Wi-Fi |
| **Сеть и браузер** | `net-device/`, `net-stack/`, `web-client/`, `browser/` | Драйвер `e1000`, стек TCP/IP, HTTP/HTTPS-клиент и Vela Browser |
| **Хранилище и обмен** | `storage/`, `vfs/`, `home-fs/`, `data-disk/`, `exchange/` | AHCI/SATA, чтение FAT32, постоянный `home.img` и том обмена |
| **Эксперименты PE32+** | `pe-kernel/`, `pe-loader/`, `win-runtime/`, `win-gui/` | Вторичные эксперименты совместимости с консольными PE32+/Win32 |
| **Утилиты и VM** | `tools/`, `vm/`, `dist/` | Конвейер сборки, упаковка образов, запуск QEMU и выходные образы |

---

## Дорожная карта и ограничения

Текущий вектор развития — чистая собственная архитектура ОС на Rust:

- [ ] **Higher-Half ядро** и полная изоляция адресных пространств
- [ ] **Полноценный SMP-планировщик** для потоков ядра и пользовательского пространства
- [ ] **Собственный ELF64 userland** с изолированными сервисами и стабильным ABI ([`SYSCALL-ARCH.md`](SYSCALL-ARCH.md))
- [ ] **Перенос GUI, сети и браузера в Ring 3**
- [ ] **Журналируемая RW-файловая система**, блочный кэш и полный VFS API
- [ ] **Проверка на реальном железе** помимо QEMU/OVMF/KVM

> [!IMPORTANT]
> **Чего в VelaOS пока нет:** demand paging, copy-on-write, полной модели процессов POSIX/NT, аппаратного ускорения GPU, нативных драйверов Wi-Fi/веб-камер/принтеров, совместимости с Wine/Windows и современного движка браузера с JavaScript/CSS/WebGL. Подтверждённые результаты относятся к QEMU/OVMF/KVM, если в подпроекте не указано иное.

---

## Участие и безопасность

Мы рады вкладу в проект! Перед созданием issue или PR прочитайте [`CONTRIBUTING.md`](CONTRIBUTING.md).

- Каждый коммит **должен** содержать строку `Signed-off-by` (`git commit -s`) по DCO 1.1 и условия лицензии **GPL-3.0-only** (inbound = outbound).
- Не добавляйте в репозиторий секреты, ключи, персональные данные, дисковые образы и сторонние установщики.
- **Правило чистого публичного дерева:** в GitHub попадает только исходный код, тесты, документация и сборочные инструменты. Сгенерированные образы, `target/`, `dist/`, логи, QA-наборы, внутренние отчёты и старые прототипы запрещены. Перед каждым push запускайте `./tools/check-public-release.sh` и включите hook командой `git config core.hooksPath .githooks`.
- Об уязвимостях сообщайте приватно согласно [`SECURITY.md`](SECURITY.md), не публикуя эксплойты в открытых issues.

---

## Автор и лицензия

- **Основатель и мейнтейнер:** Даня Габриелян (Danya Gabrielyan) — [@dengabrielyan](https://github.com/dengabrielyan)
- **Официальный репозиторий:** [github.com/dengabrielyan/VelaOS](https://github.com/dengabrielyan/VelaOS)
- **Лицензия:** GNU General Public License, version 3 only ([`GPL-3.0-only`](LICENSE))

```text
Copyright (c) 2026 Danya Gabrielyan
```

Исходный код, документация и ассеты проекта распространяются под `GPL-3.0-only`, если в файле или подпроекте не указано иное. Сторонние зависимости, шрифты и иконки сохраняют свои лицензии. ПО предоставляется **без каких-либо гарантий**.
