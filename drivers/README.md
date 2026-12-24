# rustos-drivers

`no_std`, allocation-free, host-testable contract crate for RustOS devices,
buses, resources and driver lifecycle v1.

Public modules:

* `ids` — `Bus`, `HardwareId`, PCI/USB/ACPI/platform IDs;
* `bounded` — allocation-free bounded SPSC `Channel<T, N>` with unique
  `Producer`/`Consumer` endpoints, explicit `Full`/`Empty`/`Closed` states,
  `drain_budget` completion records and `AtomicWake`/`WakeSignal`;
* `input` — normalized `InputEvent`/`InputEventKind`/`InputSource`,
  `InputChannel`/`InputProducer`/`InputConsumer` and `InputSink` for the
  driver producer → input dispatcher worker boundary (version 1);
* `matching` — `MatchRule`, specificity scoring;
* `resource` — `Resource`, `ResourceSet`, conflict detection and validation;
* `driver` — `DRIVER_CONTRACT_VERSION`, `DriverDescriptor`, `Driver`;
* `error` — `DriverError`, `ErrorStage`, `Failure`;
* `registry` — bounded `Registry` with `bind_all`, `bind_device`, `poll_all`,
  `stop_all`, `unbind_device`, `unbind_all`, `stop_device`, `restart_device`,
  `remove_device`, `counts` and allocation-free `write_report`;
* `acpi` — checksummed RSDP/RSDT/XSDT/SDT parsers and a bounded AML `_HID`
  scanner over any `AmlSource`.

Run tests with:

```sh
cargo test --manifest-path drivers/Cargo.toml
```

Current host suite (before the new CODE ONLY bounded/input additions): 18
tests (6 ACPI + 12 registry); new `bounded`/`input` unit tests are included in
the source tree and must be run in the next sequential test phase. The latest
`kernel-v3/src/drivers.rs` integration additions still require the next
sequential UEFI build/QEMU verification phase; see `.wave-mvp/drivers/report.md`.

See `../docs/drivers/README.md` for the full contract, kernel integration and
known gaps.
