use rustos_system_monitor::{Monitor, HISTORY_CAPACITY, MAX_RUN_NAME_BYTES, RECENT_CAPACITY};

#[allow(clippy::too_many_arguments)]
fn sample_pair(
    monitor: &mut Monitor,
    start_tsc: u64,
    elapsed_tsc: u64,
    idle_tsc: u64,
    free_frames: usize,
    total_frames: usize,
    heap_used: usize,
    heap_total: usize,
    context_switches: u64,
) {
    monitor.sample(
        start_tsc,
        0,
        free_frames,
        total_frames,
        heap_used,
        heap_total,
        context_switches.saturating_sub(1),
    );
    monitor.sample(
        start_tsc + elapsed_tsc,
        idle_tsc,
        free_frames,
        total_frames,
        heap_used,
        heap_total,
        context_switches,
    );
}

#[test]
fn new_is_const_and_starts_empty() {
    const INITIAL: Monitor = Monitor::new();

    assert_eq!(INITIAL.cpu_percent(), 0);
    assert_eq!(INITIAL.memory_percent(), 0);
    assert_eq!(INITIAL.heap_percent(), 0);
    assert_eq!(INITIAL.context_switches_per_second(), 0);
    assert_eq!(INITIAL.cpu_history().count(), 0);
    assert_eq!(INITIAL.memory_history().count(), 0);
    assert_eq!(INITIAL.recent().count(), 0);
}

#[test]
fn first_valid_sample_is_baseline_only() {
    let mut monitor = Monitor::new();
    monitor.sample(10_000, 2_500, 20, 100, 30, 100, 41);

    assert_eq!(monitor.cpu_percent(), 0);
    assert_eq!(monitor.memory_percent(), 0);
    assert_eq!(monitor.heap_percent(), 0);
    assert_eq!(monitor.context_switches_per_second(), 0);
    assert_eq!(monitor.cpu_history().count(), 0);
    assert_eq!(monitor.memory_history().count(), 0);

    monitor.sample(11_000, 250, 20, 100, 30, 100, 49);
    assert_eq!(monitor.cpu_percent(), 75);
    assert_eq!(monitor.memory_percent(), 80);
    assert_eq!(monitor.heap_percent(), 30);
    assert_eq!(monitor.context_switches_per_second(), 8);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [75]);
    assert_eq!(monitor.memory_history().collect::<Vec<_>>(), [80]);
}

#[test]
fn cpu_percent_uses_busy_over_elapsed_and_rounds_down() {
    let mut monitor = Monitor::new();

    sample_pair(&mut monitor, 1_000, 1_000, 1_000, 50, 100, 0, 100, 2);
    assert_eq!(monitor.cpu_percent(), 0);

    sample_pair(&mut monitor, 2_000, 1_000, 0, 50, 100, 0, 100, 3);
    assert_eq!(monitor.cpu_percent(), 100);

    sample_pair(&mut monitor, 3_000, 3, 2, 50, 100, 0, 100, 4);
    assert_eq!(monitor.cpu_percent(), 33);

    sample_pair(&mut monitor, 4_000, 3, 1, 50, 100, 0, 100, 5);
    assert_eq!(monitor.context_switches_per_second(), 1);
    assert_eq!(monitor.cpu_percent(), 66);
}

#[test]
fn memory_and_heap_handle_boundaries_and_zero_denominators() {
    let mut monitor = Monitor::new();

    sample_pair(&mut monitor, 1_000, 1_000, 0, 0, 0, 1, 0, 1);
    assert_eq!(monitor.memory_percent(), 0);
    assert_eq!(monitor.heap_percent(), 0);

    sample_pair(&mut monitor, 2_000, 1_000, 0, 0, 100, 100, 100, 2);
    assert_eq!(monitor.memory_percent(), 100);
    assert_eq!(monitor.heap_percent(), 100);

    sample_pair(&mut monitor, 3_000, 1_000, 0, 101, 100, 101, 100, 3);
    assert_eq!(monitor.memory_percent(), 0);
    assert_eq!(monitor.heap_percent(), 100);

    sample_pair(&mut monitor, 4_000, 1_000, 0, 1, 3, 1, 3, 4);
    assert_eq!(monitor.memory_percent(), 66);
    assert_eq!(monitor.heap_percent(), 33);
}

#[test]
fn extreme_values_do_not_overflow() {
    let mut monitor = Monitor::new();
    monitor.sample(0, u64::MAX, 0, 0, usize::MAX, 0, 0);
    monitor.sample(
        u64::MAX,
        u64::MAX - 1,
        usize::MAX - 1,
        usize::MAX,
        usize::MAX,
        usize::MAX,
        u64::MAX,
    );

    assert_eq!(monitor.cpu_percent(), 0);
    assert_eq!(monitor.memory_percent(), 0);
    assert_eq!(monitor.heap_percent(), 100);
    assert_eq!(monitor.context_switches_per_second(), u64::MAX);
}

#[test]
fn tsc_reset_rebaselines_without_spike_or_history_point() {
    let mut monitor = Monitor::new();
    sample_pair(&mut monitor, 5_000, 1_000, 250, 50, 100, 20, 100, 10);
    assert_eq!(monitor.cpu_percent(), 75);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [75]);

    // The TSC restarted below its previous value. Even an absurd idle delta
    // must not underflow; the interval is skipped and becomes the new baseline.
    monitor.sample(100, u64::MAX, 10, 100, 90, 100, 2);
    assert_eq!(monitor.cpu_percent(), 0);
    assert_eq!(monitor.memory_percent(), 50);
    assert_eq!(monitor.heap_percent(), 20);
    assert_eq!(monitor.context_switches_per_second(), 0);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [75]);
    assert_eq!(monitor.memory_history().collect::<Vec<_>>(), [50]);

    // The next interval is measured from the reset baseline.
    monitor.sample(600, 100, 25, 100, 40, 100, 7);
    assert_eq!(monitor.cpu_percent(), 80);
    assert_eq!(monitor.memory_percent(), 75);
    assert_eq!(monitor.heap_percent(), 40);
    assert_eq!(monitor.context_switches_per_second(), 5);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [75, 80]);
    assert_eq!(monitor.memory_history().collect::<Vec<_>>(), [50, 75]);
}

#[test]
fn stalled_or_inconsistent_tsc_is_ignored() {
    let mut monitor = Monitor::new();
    sample_pair(&mut monitor, 1_000, 1_000, 500, 25, 100, 10, 100, 10);
    assert_eq!(monitor.cpu_percent(), 50);

    // No elapsed time: no division by zero and no history point.
    monitor.sample(2_000, 0, 0, 100, 99, 100, 99);
    assert_eq!(monitor.cpu_percent(), 0);
    assert_eq!(monitor.memory_percent(), 75);
    assert_eq!(monitor.heap_percent(), 10);
    assert_eq!(monitor.context_switches_per_second(), 0);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [50]);

    // Idle accounting exceeds the TSC delta: invalid interval.
    monitor.sample(3_000, 1_001, 0, 100, 0, 100, 120);
    assert_eq!(monitor.cpu_percent(), 0);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [50]);
    assert_eq!(monitor.context_switches_per_second(), 0);

    // Valid interval after the rebaseline.
    monitor.sample(4_000, 750, 50, 100, 25, 100, 130);
    assert_eq!(monitor.cpu_percent(), 25);
    assert_eq!(monitor.memory_percent(), 50);
    assert_eq!(monitor.heap_percent(), 25);
    assert_eq!(monitor.context_switches_per_second(), 10);
    assert_eq!(monitor.cpu_history().collect::<Vec<_>>(), [50, 25]);
    assert_eq!(monitor.memory_history().collect::<Vec<_>>(), [75, 50]);
}

#[test]
fn discontinuity_does_not_disturb_full_history_ring() {
    let mut monitor = Monitor::new();
    monitor.sample(0, 0, 100, 100, 0, 100, 0);
    for i in 1..=60u64 {
        monitor.sample(i * 100, 50, 50, 100, 5, 100, i);
    }
    assert_eq!(monitor.cpu_history().count(), 60);
    assert_eq!(monitor.cpu_history().next(), Some(50));

    monitor.sample(1_000, 0, 0, 100, 100, 100, 999);
    assert_eq!(monitor.cpu_history().count(), 60);
    assert_eq!(monitor.cpu_history().next(), Some(50));
    assert_eq!(monitor.cpu_history().last(), Some(50));

    monitor.sample(2_000, 0, 0, 100, 100, 100, 1);
    let cpu_history: Vec<_> = monitor.cpu_history().collect();
    let memory_history: Vec<_> = monitor.memory_history().collect();
    assert_eq!(cpu_history.len(), 60);
    assert_eq!(cpu_history[0], 50);
    assert_eq!(*cpu_history.last().unwrap(), 100);
    assert_eq!(memory_history.len(), 60);
    assert_eq!(memory_history[0], 50);
    assert_eq!(*memory_history.last().unwrap(), 100);
}

#[test]
fn decreasing_context_switches_does_not_wrap() {
    let mut monitor = Monitor::new();
    monitor.sample(0, 0, 50, 100, 0, 100, 1_000);
    monitor.sample(1_000, 500, 50, 100, 0, 100, 1_010);
    assert_eq!(monitor.context_switches_per_second(), 10);

    monitor.sample(2_000, 500, 50, 100, 0, 100, 3);
    assert_eq!(monitor.context_switches_per_second(), 0);
    assert_eq!(monitor.cpu_percent(), 50);

    monitor.sample(3_000, 500, 50, 100, 0, 100, 9);
    assert_eq!(monitor.context_switches_per_second(), 6);
}

#[test]
fn histories_keep_last_60_points_oldest_first() {
    let mut monitor = Monitor::new();
    monitor.sample(0, 0, 100, 100, 0, 100, 0);

    let mut expected_cpu = Vec::new();
    let mut expected_memory = Vec::new();
    for i in 1..=75u64 {
        let cpu = (i % 101) as u8;
        let memory = ((i * 7) % 101) as u8;
        monitor.sample(
            i * 100,
            100 - cpu as u64,
            100 - memory as usize,
            100,
            0,
            100,
            i,
        );
        expected_cpu.push(cpu);
        expected_memory.push(memory);
    }

    let cpu_history: Vec<_> = monitor.cpu_history().collect();
    let memory_history: Vec<_> = monitor.memory_history().collect();
    assert_eq!(cpu_history.len(), HISTORY_CAPACITY);
    assert_eq!(memory_history.len(), HISTORY_CAPACITY);
    assert_eq!(
        cpu_history,
        expected_cpu[expected_cpu.len() - HISTORY_CAPACITY..]
    );
    assert_eq!(
        memory_history,
        expected_memory[expected_memory.len() - HISTORY_CAPACITY..]
    );
    assert_eq!(monitor.cpu_percent(), *cpu_history.last().unwrap());
    assert_eq!(monitor.memory_percent(), *memory_history.last().unwrap());
}

#[test]
fn recent_runs_are_lifo_and_keep_last_16() {
    let mut monitor = Monitor::new();
    for i in 0..20u32 {
        let name = format!("run-{i}.exe");
        let code = if i % 2 == 0 { Some(i) } else { None };
        monitor.record_exit(&name, code, u64::from(i) * 100);
    }

    let recent: Vec<_> = monitor.recent().collect();
    assert_eq!(recent.len(), RECENT_CAPACITY);
    for (offset, run) in recent.iter().enumerate() {
        let i = 19 - offset as u32;
        assert_eq!(run.name(), format!("run-{i}.exe"));
        assert_eq!(run.code, if i.is_multiple_of(2) { Some(i) } else { None });
        assert_eq!(run.elapsed_ms, u64::from(i) * 100);
    }
}

#[test]
fn run_names_truncate_on_utf8_boundary() {
    let mut monitor = Monitor::new();

    let exact = "a".repeat(MAX_RUN_NAME_BYTES);
    monitor.record_exit(&exact, Some(0), 1);
    assert_eq!(monitor.recent().next().unwrap().name(), exact);

    // 63 ASCII bytes plus a two-byte character: the whole character is dropped.
    let mut boundary = "b".repeat(MAX_RUN_NAME_BYTES - 1);
    boundary.push('é');
    monitor.record_exit(&boundary, None, 2);
    let run = monitor.recent().next().unwrap();
    assert_eq!(run.name(), "b".repeat(MAX_RUN_NAME_BYTES - 1));
    assert_eq!(run.name().len(), MAX_RUN_NAME_BYTES - 1);
    assert!(run.name().is_char_boundary(run.name().len()));

    // UTF-8 shorter than the byte cap is preserved intact.
    monitor.record_exit("тест.exe", Some(0xC000_013A), 3);
    let run = monitor.recent().next().unwrap();
    assert_eq!(run.name(), "тест.exe");
    assert_eq!(run.code, Some(0xC000_013A));
    assert_eq!(run.elapsed_ms, 3);
}

#[test]
fn empty_run_name_is_valid() {
    let mut monitor = Monitor::new();
    monitor.record_exit("", None, 0);
    let run = monitor.recent().next().unwrap();
    assert_eq!(run.name(), "");
    assert_eq!(run.code, None);
    assert_eq!(run.elapsed_ms, 0);
}
