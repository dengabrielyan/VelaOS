# 3. Реестр первичных открытых источников

Проверка ссылок и версий выполнена **2026-12-24** через официальные сайты и
поисковый индекс. Приоритет отдавался первичным спецификациям организаций-
авторов (UEFI Forum, PCI-SIG, USB-IF, Intel, OASIS, IEEE, The Open Group,
W3C, NIST, IETF, Microsoft, Linux Foundation/freedesktop.org). Где документ
платный/требует регистрации, это отмечено; RustOS реализует только открыто
описанные требования и собственный код.

> Некоторые официальные сайты (например, `uefi.org` и `intel.com`) отдают
> автоматическому `curl` код 403 anti-bot, но страницы доступны в браузере и
> проиндексированы поиском. Это ограничение доступа к сайту, а не отсутствие
> стандарта.

## 3.1. Платформа, прошивка и устройства

| ID | Источник и версия | Прямая ссылка | Что задаёт для RustOS | Доступ |
|---|---|---|---|---|
| S-UEFI | Unified Extensible Firmware Interface Specification 2.11 (UEFI Forum) | <https://uefi.org/specifications> · PDF: <https://uefi.org/sites/default/files/resources/UEFI_Spec_Final_2.11.pdf> | GPT/ESP, загрузочные образы и Boot Manager (`BootOrder`/`BootNext`), GOP, `ExitBootServices`, Runtime Services, capsule update/recovery | бесплатно, read-only; сайт может требовать браузер |
| S-UEFI-GPT | UEFI 2.11, раздел 5 «GUID Partition Table (GPT) Disk Layout» | <https://uefi.org/specs/UEFI/2.11/05_GUID_Partition_Table_Format.html> | защитный MBR, primary/backup GPT, CRC32 заголовка/таблицы, тип ESP | бесплатно; HTML на `uefi.org` |
| S-UEFI-BOOT | UEFI 2.11, раздел 3 «Boot Manager» | <https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html> | порядок загрузки, `BootNext`, `OsIndications`, OS-defined recovery | бесплатно; HTML на `uefi.org` |
| S-ACPI | Advanced Configuration and Power Interface (ACPI) Specification 6.6 (UEFI Forum) | <https://uefi.org/specs/ACPI/6.6/> · новость: <https://uefi.org/node/5172> | ACPI tables, пространства состояний G0/G1/G2, S5 soft-off, `_S5`, питание/устройства | бесплатно; сайт может требовать браузер |
| S-PCIE | PCI Express Base Specification (PCI-SIG), актуальная ветка 7.1 / обзор | <https://pcisig.com/specification-overview/pci-express-base> · <https://pcisig.com/specification/pci-express-base-specification-revision-71> | PCI/PCIe configuration space, BAR, capabilities, bus mastering, MSI/MSI-X, DMA-модель | обзор открыт; полный текст платный/для членов PCI-SIG |
| S-USB32 | Universal Serial Bus Specification: USB 2.0 и USB 3.2 (USB-IF) | <https://www.usb.org/document-library/usb-20-specification> · <https://www.usb.org/usb-32-0> | архитектура USB 2.0/3.x, дескрипторы, endpoints, transfer types, совместимость | бесплатная загрузка с USB-IF |
| S-XHCI | eXtensible Host Controller Interface for USB (xHCI) Requirements Specification, Intel doc 625472, rev. 1.2b (2023) | <https://cdrdv2-public.intel.com/625472/625472_xHCI_Rev1_2b.pdf> | регистры/команды/event ring/context/TRB xHCI, слоты, endpoints, transfers | PDF открыт |
| S-USB-HID | USB Human Interface Devices: Device Class Definition for HID 1.11 и HID Usage Tables | <https://usb.org/hid> | HID report descriptors, boot keyboard/mouse, generic usages | бесплатно, USB-IF |
| S-UVC | USB Video Class v1.5 Document Set (USB-IF) | <https://www.usb.org/document-library/video-class-v15-document-set> | VC/VS descriptors, formats/frames, control и streaming интерфейсы UVC | бесплатно, USB-IF |
| S-UAC | USB Device Class Definition for Audio Devices Release 2.0 (USB-IF; библиотека обновлена в 2026) | <https://www.usb.org/documents?search=Audio+2.0> · PDF: <https://www.usb.org/sites/default/files/Audio2_with_Errata_and_ECN_through_Sep_14_2026.pdf> | аудиоинтерфейсы/endpoints USB Audio, если USB-звук появится вне P0 | бесплатно, USB-IF |
| S-VIRTIO | Virtual I/O Device (VIRTIO) Version 1.2, OASIS Committee Specification 01 (01.07.2022) | <https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html> | PCI modern virtio (vendor `0x1AF4`), split virtqueue, device/queue negotiation, virtio-blk/input/net/gpu/sound | открыто, OASIS |
| S-HDA | Intel High Definition Audio Specification, Rev. 1.0a | <https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf> | HDA controller registers, CORB/RIRB, codec/widgets, stream descriptors, PCM | PDF открыт; `intel.com` может требовать браузер |
| S-WLAN | IEEE Std 802.11-2024 — Wireless LAN MAC and PHY (заменяет 802.11-2020) | <https://standards.ieee.org/ieee/802.11/10548/> | базовая WLAN-архитектура, кадры/сканирование/ассоциация; WPA2/WPA3 дополнительно требует IEEE 802.11i и профиль Wi-Fi Alliance | страница открыта; полный текст по подписке/Get Program |
| S-INTEL-SDM | Intel 64 and IA-32 Architectures Software Developer Manuals | <https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html> | x86_64 paging, NX/EFER, TSS/IST, прерывания, CPL/кольца, CR0/CR3/CR4 | бесплатные PDF; сайт может требовать браузер |

## 3.2. Операционная система, файлы, рабочий стол и доступность

| ID | Источник и версия | Прямая ссылка | Что задаёт для RustOS | Доступ |
|---|---|---|---|---|
| S-POSIX | POSIX.1-2024 / IEEE Std 1003.1-2024, Base Specifications Issue 8 | <https://pubs.opengroup.org/onlinepubs/9799919799/> · IEEE: <https://standards.ieee.org/ieee/1003.1/7700/> | эталон контрактов процессов, файлов, прав, времени, ошибок; RustOS не обещает POSIX ABI | онлайн свободно |
| S-SCHED | POSIX `sched.h` (Issue 8) | <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sched.h.html> | политики/параметры планирования, `sched_yield`, приоритеты, взаимодействие с процессами | онлайн свободно |
| S-STAT | POSIX `sys/stat.h` (Issue 8) | <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_stat.h.html> | типы файлов, владелец/группа, mode-биты прав, временные метки, `chmod`-семантика | онлайн свободно |
| S-UNISTD | POSIX `unistd.h` (Issue 8) | <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/unistd.h.html> | uid/gid, `fork`/`exec`/`wait`-аналоги, чтение/запись, `fsync` | онлайн свободно |
| S-FHS | Filesystem Hierarchy Standard 3.0 | <https://refspecs.linuxfoundation.org/FHS_3.0/fhs-3.0.html> | предсказуемое размещение системных/пользовательских данных, read-only `/usr`-подобные области | открыто |
| S-XDG-BASE | XDG Base Directory Specification 0.8 | <https://specifications.freedesktop.org/basedir-spec/latest/> | разделение data/config/cache/state/runtime и проверка абсолютных путей | открыто |
| S-XDG-ENTRY | Desktop Entry Specification 1.5 | <https://specifications.freedesktop.org/desktop-entry-spec/latest/> | формат ярлыков/меню приложений и локализованных имён (для совместимого импорта; собственный UI может иметь свой формат) | открыто |
| S-XDG-DIRS | xdg-user-dirs (описание пользовательских каталогов) | <https://www.freedesktop.org/wiki/Software/xdg-user-dirs/> | смысл `Desktop`, `Downloads`, `Documents` и локализованных имён | открыто |
| S-FAT32 | Microsoft Extensible Firmware Initiative FAT32 File System Specification v1.03 (06.12.2000) | <https://download.microsoft.com/download/1/6/1/161ba512-40e2-4cc9-843a-923143f3456c/fatgen103.doc> · сравнение ФС: <https://learn.microsoft.com/en-us/windows/win32/fileio/filesystem-functionality-comparison> | BPB, FAT, кластеры, каталоги/LFN, совместимость FAT32 (загрузочный ESP и обмен) | DOC открыт у Microsoft |
| S-WCAG | Web Content Accessibility Guidelines (WCAG) 2.2, W3C Recommendation (12.12.2024) | <https://www.w3.org/TR/WCAG22/> | контраст, масштабируемость, клавиатурная навигация, видимый фокус, понятные ошибки | открыто |
| S-NIST | NIST SP 800-63B-4, Digital Identity Guidelines: Authentication and Authenticator Management | <https://pages.nist.gov/800-63-4/sp800-63b.html> | политика паролей/аутентификаторов для P1-профилей: длина, blocklist, отсутствие периодической смены, защита хранилища | открыто |

## 3.3. PE/Win32 и Windows-совместимость

| ID | Источник и версия | Прямая ссылка | Что задаёт для RustOS | Доступ |
|---|---|---|---|---|
| S-PE | PE Format (Microsoft Learn, спецификация Portable Executable/COFF) | <https://learn.microsoft.com/en-us/windows/win32/debug/pe-format> | DOS/COFF/optional headers, PE32+, секции, RVA, импорт/экспорт/релокации, подписи | открыто |
| S-X64-ABI | x64 ABI conventions и x64 calling convention (Microsoft Learn) | <https://learn.microsoft.com/en-us/cpp/build/x64-software-conventions> · <https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention> | регистры аргументов, shadow space, callee-saved, стек/исключения x64 | открыто |
| S-WIN-PROC | Process and Thread Functions (Win32) | <https://learn.microsoft.com/en-us/windows/win32/procthread/process-and-thread-functions> | семантика процессов/потоков, `CreateProcess`, `ExitProcess`, `CreateThread`, ожидания | открыто |
| S-WIN-MSG | Messages and Message Queues / `GetMessage` (Win32) | <https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getmessage> | очередь сообщений, порядок доставки, `WM_QUIT`, цикл окна | открыто |
| S-WIN-FILE | File Management Functions (Win32) | <https://learn.microsoft.com/en-us/windows/win32/fileio/file-management-functions> | контракты файловых API/дескрипторов, которые shim отображает на свои guest-FD | открыто |
| S-WINRE | Windows Recovery Environment (Windows RE) — техническое описание | <https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/windows-recovery-environment--windows-re--technical-reference> | ориентир пользовательского сценария восстановления после повторных неудачных загрузок; не требование совместимости | открыто |
| S-RFC2119 | RFC 2119, Key words for use in RFCs to Indicate Requirement Levels | <https://www.rfc-editor.org/rfc/rfc2119.html> | точная семантика MUST/SHOULD/MAY в требованиях и критериях приёмки | открыто |

## 3.4. Сеть, HTTP и TLS

| ID | Источник | Прямая ссылка | Что задаёт для RustOS | Доступ |
|---|---|---|---|---|
| S-RFC791 | RFC 791, Internet Protocol (IPv4) | <https://www.rfc-editor.org/rfc/rfc791.html> | IPv4-заголовок, фрагментация, TTL, адресация | открыто |
| S-RFC826 | RFC 826, ARP | <https://www.rfc-editor.org/rfc/rfc826.html> | разрешение IPv4 → MAC, request/reply | открыто |
| S-RFC792 | RFC 792, ICMP | <https://www.rfc-editor.org/rfc/rfc792.html> | echo request/reply и ошибки ICMP | открыто |
| S-RFC768 | RFC 768, UDP | <https://www.rfc-editor.org/rfc/rfc768.html> | датаграммы, порты, checksum | открыто |
| S-RFC9293 | RFC 9293, Transmission Control Protocol (TCP) | <https://www.rfc-editor.org/rfc/rfc9293.html> | TCP-состояния, seq/ack, окно, ретрансмиссия, close/reset | открыто |
| S-RFC2131 | RFC 2131, Dynamic Host Configuration Protocol (DHCPv4) | <https://www.rfc-editor.org/rfc/rfc2131.html> | Discover/Offer/Request/Ack, lease T1/T2, renew/rebind | открыто |
| S-RFC1034 | RFC 1034, Domain Names — Concepts and Facilities | <https://www.rfc-editor.org/rfc/rfc1034.html> | DNS-имена, зоны, рекурсия, ошибки NXDOMAIN | открыто |
| S-RFC1035 | RFC 1035, Domain Names — Implementation and Specification | <https://www.rfc-editor.org/rfc/rfc1035.html> | DNS wire format, compression, A/AAAA, UDP/TCP fallback | открыто |
| S-RFC9110 | RFC 9110, HTTP Semantics | <https://www.rfc-editor.org/rfc/rfc9110.html> | методы, статусы, заголовки, URI, кэширование/условия | открыто |
| S-RFC9112 | RFC 9112, HTTP/1.1 | <https://www.rfc-editor.org/rfc/rfc9112.html> | framing, `Content-Length`, chunked, connection management | открыто |
| S-RFC9846 | RFC 9846, TLS 1.3 (July 2026; obsoletes RFC 8446) | <https://www.rfc-editor.org/rfc/rfc9846.html> · предыдущая: <https://www.rfc-editor.org/rfc/rfc8446.html> | TLS 1.3 handshake, запись, проверка сертификата/имени, алерты | открыто |
| S-RFC5280 | RFC 5280, Internet X.509 PKI Certificate and CRL Profile | <https://www.rfc-editor.org/rfc/rfc5280.html> | цепочка X.509, срок действия, расширения, базовые ограничения | открыто |
| S-CABF | CA/Browser Forum Baseline Requirements for TLS Server Certificates | <https://cabforum.org/working-groups/server/baseline-requirements/> | современные WebPKI-профили сертификатов, которые проверяет TLS-клиент | открыто |

## 3.5. Обновления, восстановление и моделирование сети

| ID | Источник | Прямая ссылка | Что задаёт для RustOS | Доступ |
|---|---|---|---|---|
| S-TUF | The Update Framework (TUF) Specification, v1.0.37 (08.10.2026) | <https://theupdateframework.github.io/specification/latest/> | подписанные метаданные/роли, пороги, защита от rollback/freeze/mix-and-match для P1-обновлений | открыто |
| S-QEMU-NET | QEMU System Emulation: Network emulation | <https://www.qemu.org/docs/master/system/devices/net.html> | явное различие user-mode NAT (`-netdev user`, `10.0.2.0/24`, DHCP/DNS QEMU, без root) и TAP/bridge (требует `/dev/net/tun` и прав); hostfwd | открыто |

## 3.6. Как источники связаны с матрицей

- Каждая строка [`02-capability-matrix.md`](02-capability-matrix.md) содержит
  прямую ссылку на один или несколько источников из этого реестра.
- Нормативные требования в [`01-requirements.md`](01-requirements.md) не
  копируют текст стандартов; они формулируют проверяемый минимум RustOS.
- Если открытой спецификации недостаточно (например, WPA3 или firmware
  конкретного Wi-Fi адаптера), требование явно относится к P1/физическому
  этапу и не выдаётся за подтверждённое в эмуляторе.
