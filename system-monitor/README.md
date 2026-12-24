# `rustos-system-monitor`

Слой данных для RustOS Task Manager без отрисовки: `#![no_std]`, только
`core`, без `alloc`, `unsafe`, внешних зависимостей и фоновых потоков.
Вызовы делает интегратор; состояние полностью находится в `Monitor`.

## Контракт

```rust
pub struct Monitor;
impl Monitor {
    pub const fn new() -> Self;
    pub fn sample(
        &mut self,
        now_tsc: u64,
        idle_tsc_since_previous_sample: u64,
        free_frames: usize,
        total_frames: usize,
        heap_used: usize,
        heap_total: usize,
        context_switches: u64,
    );
    pub fn cpu_percent(&self) -> u8;
    pub fn memory_percent(&self) -> u8;
    pub fn heap_percent(&self) -> u8;
    pub fn context_switches_per_second(&self) -> u64;
    pub fn cpu_history(&self) -> impl Iterator<Item = u8>;    // до 60, старые -> новые
    pub fn memory_history(&self) -> impl Iterator<Item = u8>; // до 60, старые -> новые

    pub fn record_exit(&mut self, name: &str, code: Option<u32>, elapsed_ms: u64);
    pub fn recent(&self) -> impl Iterator<Item = &Run>;       // новые -> старые, до 16
}

pub struct Run;
impl Run {
    pub fn name(&self) -> &str;
    pub code: Option<u32>;
    pub elapsed_ms: u64;
}
```

- `sample` вызывается раз в секунду. `now_tsc` и `context_switches` —
  накопительные счётчики; `idle_tsc_since_previous_sample` — простой за
  прошедший интервал; `free_frames/total_frames` и `heap_used/heap_total` —
  текущие значения.
- Первый валидный `sample` только запоминает базу TSC и переключений. Первые
  показания и первая точка историй появляются после второго валидного вызова.
  До этого проценты и частота переключений равны нулю, истории пусты.
- CPU: `(ΔTSC - idle) * 100 / ΔTSC`, округление вниз. Память:
  `(total_frames - free_frames) * 100 / total_frames`; heap:
  `heap_used * 100 / heap_total`. Результат всегда `0..=100`, при нулевом
  знаменателе — `0`; `free_frames > total_frames` прижимается к нулю
  использованных кадров, `heap_used > heap_total` — к `100%`.
- Если `now_tsc <= previous_tsc` либо `idle_tsc > ΔTSC`, интервал считается
  разрывом (сброс/переполнение/рассинхронизация): точка в истории не
  добавляется, счётчики перебазируются на текущие значения, текущие
  `cpu_percent` и `context_switches_per_second` становятся нулём. Следующий
  валидный интервал считается уже от новой базы. Старые точки истории
  сохраняются; `memory_percent` и `heap_percent` сохраняют последние валидные
  значения.
- Уменьшение `context_switches` не даёт переполнения: частота за этот интервал
  равна `0`, база обновляется.
- `cpu_history()` и `memory_history()` всегда обновляются одной парой, хранят
  до 60 последних валидных секунд и идут от старых точек к новым.
- `record_exit` кладёт факт завершения PE в кольцо из 16 записей; старая
  запись вытесняется. `recent()` возвращает от последнего запуска к более
  старым. Имя хранится inline до `MAX_RUN_NAME_BYTES = 64` байт; длинное имя
  обрезается по границе UTF-8. `code = None` означает отсутствие кода выхода.
- `context_switches_per_second()` — необязательное вспомогательное поле:
  прирост накопительного счётчика за последний валидный секундный интервал.

## Интеграция

Подключить path-зависимостью:

```toml
rustos-system-monitor = { path = "../system-monitor" }
```

```rust
use rustos_system_monitor::Monitor;

let mut monitor = Monitor::new();
// Раз в секунду, по реальным счётчикам ядра:
monitor.sample(now_tsc, idle_ticks, free_frames, total_frames,
               heap_used, heap_total, context_switches);

let cpu = monitor.cpu_percent();
let memory = monitor.memory_percent();
let heap = monitor.heap_percent();
let mut graph = [0u8; 60];
for (point, value) in graph.iter_mut().zip(monitor.cpu_history()) {
    *point = value;
}

// После завершения реального PE:
monitor.record_exit("demo.exe", Some(exit_code), elapsed_ms);
for run in monitor.recent() {
    let _ = (run.name(), run.code, run.elapsed_ms);
}
```

## Проверка

Из каталога `system-monitor/`:

```sh
cargo test
cargo build --release --target x86_64-unknown-uefi
```

`cargo test` запускает host-тесты публичного контракта (первый/второй
`sample`, проценты и округление, переполнение, сбросы TSC и счётчика
переключений, кольца истории и запусков, UTF-8-обрезка имён).
`cargo build --release --target x86_64-unknown-uefi` собирает саму
библиотеку под реальный UEFI target без `std`, `alloc` и сторонних crates.
