# RustOS · проверка свидетельств

- Сформировано: `2026-12-24T11:38:49Z`
- Манифест: `docs/os-spec/manifest.json`
- Режим: `strict`
- Ограничение возраста: по записям манифеста
- Итог: **FAIL**

## Сводка

| Всего | PASS | FAIL | Обязательных FAIL | Необязательных FAIL |
|---:|---:|---:|---:|---:|
| 18 | 9 | 9 | 0 | 9 |

## Записи

| ID | Обязательно | Область | Вид | Владелец | Статус | Возраст, ч | Файл | Причина |
|---|---|---|---|---|---|---:|---|---|
| `release.package_manifest` | да | `emulator` | `release-manifest` | `release` | **PASS** | 2.49 | `stage2-qa/dist/manifest.env` | ok |
| `release.package_hashes` | да | `emulator` | `artifact-hash` | `release` | **PASS** | 2.49 | `stage2-qa/dist/SHA256SUMS` | ok |
| `release.stage2_image` | да | `emulator` | `artifact-hash` | `release` | **PASS** | 2.49 | `stage2-qa/dist/rustos-stage2.img` | ok |
| `emulator.stage2_boot` | да | `emulator` | `qemu-run` | `release` | **PASS** | 2.48 | `stage2-qa/artifacts/image.log` | ok |
| `emulator.desktop_matrix` | да | `emulator` | `qa-report` | `qa` | **PASS** | 2.47 | `desktop-qa/artifacts/20261224T090955Z-715165/report.json` | ok |
| `emulator.gui_interaction` | да | `emulator` | `qemu-run` | `release` | **PASS** | 2.48 | `kernel-v3/artifacts/gui-serial.log` | ok |
| `emulator.workspace_persistence` | нет | `emulator` | `qemu-run` | `qa` | **SOURCE_NEWER** | 2.51 | `kernel-v3/artifacts/workspace-5.log` | evidence predates source change(s): kernel-v3/build/kernel-v3-gui.img |
| `emulator.native_pe_repeat` | нет | `emulator` | `qa-report` | `qa` | **PASS** | 2.03 | `desktop-qa/native-artifacts/wave-baseline-native-1/report.md` | ok |
| `emulator.data_disk` | нет | `emulator` | `qemu-run` | `release` | **SOURCE_NEWER** | 2.65 | `data-disk/artifacts/uefi-smoke-serial.log` | evidence predates source change(s): data-disk/src/lib.rs |
| `mvp.qa_report_md` | нет | `emulator` | `qa-report` | `qa` | **MARKER_MISSING** | 1.41 | `mvp-qa/artifacts/latest/report.md` | required marker(s) missing: '\| `baseline-pointer-256m-800x600` \| **PASSED** \|', '\| `home-reboot` \| **PASSED** \|', '\| `no-inputs-graceful` \| **PASSED** \|', '\| `network-device-e1000` \| **PASSED** \|', '\| `network-device-absent` \| **PASSED** \|', '\| `audio-hda-wav` \| **PASSED** \|', '\| `audio-no-hda` \| **PASSED** \|', '\| `network-dns` \| **PASSED** \|', '\| `network-offline` \| **PASSED** \|', '\| `browser-download-reboot` \| **PASSED** \|', '\| `exchange-import-reboot` \| **PASSED** \|', '\| `settings-audio` \| **PASSED** \|', '\| `start-menu-pointer-512m-1280x800` \| **PASSED** \|', '\| `start-menu-pointer-256m-800x600` \| **PASSED** \|', '\| `start-menu-ps2-relative` \| **PASSED** \|', '\| `start-menu-sdl-wayland` \| **PASSED** \|' |
| `mvp.qa_report_json` | нет | `emulator` | `qa-report` | `qa` | **MARKER_MISSING** | 1.41 | `mvp-qa/artifacts/latest/report.json` | required marker(s) missing: '"name": "baseline-pointer-256m-800x600"', '"name": "home-reboot"', '"name": "no-inputs-graceful"', '"name": "network-device-e1000"', '"name": "network-device-absent"', '"name": "audio-hda-wav"', '"name": "audio-no-hda"', '"name": "network-dns"', '"name": "network-offline"', '"name": "browser-download-reboot"', '"name": "exchange-import-reboot"', '"name": "settings-audio"', '"name": "start-menu-pointer-512m-1280x800"', '"name": "start-menu-pointer-256m-800x600"', '"name": "start-menu-ps2-relative"', '"name": "start-menu-sdl-wayland"' |
| `wave.desktop_matrix_latest` | нет | `emulator` | `qa-report` | `release + qa` | **MARKER_MISSING** | 0.39 | `desktop-qa/artifacts/latest/report.json` | required marker(s) missing: '"name": "core-512m-1280x800"', '"name": "core-768m-1920x1080"', '"name": "no-ps2-512m"' |
| `wave.stage2_integrated_boot` | нет | `emulator` | `qemu-run` | `release` | **MARKER_MISSING** | 2.48 | `stage2-qa/artifacts/image.log` | required marker(s) missing: '[wifi] PASS virtual model only', '[net] stack init mode=dhcp', '[web] init rng=ok', '[capture] init:', '[audio] probing Intel HDA' |
| `wave.nic_standalone_qemu` | нет | `emulator` | `qemu-run` | `nic` | **PASS** | 0.30 | `net-device/artifacts/qemu-e1000-selftest.log` | ok |
| `wave.netstack_qemu_http` | нет | `emulator` | `qemu-run` | `net-stack` | **PASS** | 0.22 | `.wave-mvp/net-stack/artifacts/qemu-e1000-http-linkdown-summary.log` | ok |
| `wave.audio_isolated_qemu` | нет | `emulator` | `qa-report` | `audio` | **SOURCE_NEWER** | 1.35 | `.wave-mvp/audio/artifacts/mvp-qa/audio-resume-1/report.json` | evidence predates source change(s): kernel-v3/src/audio.rs |
| `wave.capture_isolated_qemu` | нет | `emulator` | `qemu-run` | `capture` | **SOURCE_NEWER** | 0.27 | `.wave-mvp/capture/artifacts/capture-qemu-virtual-test-gui.log` | evidence predates source change(s): kernel-v3/src/capture.rs |
| `wave.webclient_isolated_qemu` | нет | `emulator` | `qemu-run` | `web-client + browser + exchange` | **SOURCE_NEWER** | 0.26 | `.wave-mvp/web-client/artifacts/run5-console.log` | evidence predates source change(s): kernel-v3/src/web_client.rs |

## Команды воспроизведения

- `release.package_manifest`: `cd stage2-qa && ./make-stage2-esp.py --kernel ../kernel-v3/build/kernel-v3-gui.efi`
- `release.package_hashes`: `sha256sum -c stage2-qa/dist/SHA256SUMS (из каталога stage2-qa/dist)`
- `release.stage2_image`: `cd stage2-qa && ./make-stage2-esp.py --kernel ../kernel-v3/build/kernel-v3-gui.efi`
- `emulator.stage2_boot`: `cd stage2-qa && ./verify-stage2.py --image dist/rustos-stage2.img --mode gui --strict-pixels`
- `emulator.desktop_matrix`: `python3 desktop-qa/run_desktop_qa.py`
- `emulator.gui_interaction`: `./kernel-v3/run-gui.sh --test`
- `emulator.workspace_persistence`: `python3 kernel-v3/tools/workspace_test.py`
- `emulator.native_pe_repeat`: `python3 desktop-qa/native_suite.py`
- `emulator.data_disk`: `python3 data-disk/selftest/drive_qemu.py`
- `mvp.qa_report_md`: `python3 mvp-qa/run_mvp_qa.py`
- `mvp.qa_report_json`: `python3 mvp-qa/run_mvp_qa.py`
- `wave.desktop_matrix_latest`: `python3 desktop-qa/run_desktop_qa.py`
- `wave.stage2_integrated_boot`: `cd stage2-qa && ./verify-stage2.py --image dist/rustos-stage2.img --mode gui --strict-pixels`
- `wave.nic_standalone_qemu`: `cd net-device && ./run.sh`
- `wave.netstack_qemu_http`: `Изолированный qemu-harness net-stack с e1000 и user-NAT (см. .wave-mvp/net-stack/)`
- `wave.audio_isolated_qemu`: `python3 mvp-qa/run_mvp_qa.py --profile audio-hda-wav --image <isolated-audio-efi>`
- `wave.capture_isolated_qemu`: `python3 .wave-mvp/capture/tools/qemu_test.py (режим virtual-test)`
- `wave.webclient_isolated_qemu`: `python3 .wave-mvp/web-client/artifacts/qemu_web_scenario.py --run-dir <unique>`

## Правило интерпретации

Код 0 означает, что все обязательные (а в strict-режиме — все) свидетельства существуют, не старше допустимого возраста, не датированы будущим временем, соответствуют SHA-256 (если задан), содержат нужные маркеры, не содержат запрещённых маркеров и новее перечисленных исходников. Это проверка деклараций и артефактов, а не повторный запуск QEMU; независимую приёмку выполняет QA.
