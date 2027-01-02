//! Measure the real process with a controlling PTY. Socket-based decoder tests
//! cannot detect platform-specific /dev/tty readiness failures.
use super::*;

#[cfg(target_os = "linux")]
struct Sample {
    ticks: u64,
    switches: u64,
    rss_kib: u64,
}

#[cfg(target_os = "linux")]
fn sample(pid: u32) -> io::Result<Sample> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields = stat[stat.rfind(')').unwrap() + 2..]
        .split_whitespace()
        .collect::<Vec<_>>();
    assert_ne!(
        fields[0], "Z",
        "must measure a living application, not a zombie"
    );
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let value = |key: &str| -> u64 {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    Ok(Sample {
        ticks: fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap(),
        switches: value("voluntary_ctxt_switches:") + value("nonvoluntary_ctxt_switches:"),
        rss_kib: value("VmRSS:"),
    })
}

#[cfg(target_os = "macos")]
fn sample(pid: u32) -> io::Result<libc::proc_taskinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: the kernel writes PROC_PIDTASKINFO into a matching, sized buffer.
    let count = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if count != size {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init() })
}

fn rss_kib(pid: u32) -> io::Result<u64> {
    let sample = sample(pid)?;
    #[cfg(target_os = "macos")]
    return Ok(sample.pti_resident_size / 1024);
    #[cfg(target_os = "linux")]
    return Ok(sample.rss_kib);
}

fn check_idle_budget(app: &mut ApplicationPty, active: bool) -> io::Result<()> {
    assert!(app.child.try_wait()?.is_none());
    let pid = app.child.process_id().expect("application PID");
    // Exclude startup, command completion, and the final publication frame.
    thread::sleep(Duration::from_millis(300));
    let before = sample(pid)?;
    let start = Instant::now();
    thread::sleep(Duration::from_secs(1));
    let after = sample(pid)?;
    let seconds = start.elapsed().as_secs_f64();
    assert!(app.child.try_wait()?.is_none());
    #[cfg(target_os = "macos")]
    {
        let ticks = (after.pti_total_user - before.pti_total_user)
            + (after.pti_total_system - before.pti_total_system);
        let cpu = cpu_seconds(ticks) / seconds;
        let calls = (after.pti_syscalls_unix - before.pti_syscalls_unix) as f64 / seconds;
        eprintln!(
            "active={active}: CPU={:.2}%, Unix syscalls/s={calls:.1}",
            cpu * 100.
        );
        assert!(cpu <= 0.03, "idle CPU exceeded budget: {:.2}%", cpu * 100.);
        // Also catch rapid retries when CI load limits the CPU available to the child.
        assert!(calls <= 1500., "quiet terminal made {calls:.1} syscalls/s");
    }
    #[cfg(target_os = "linux")]
    {
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        let cpu = (after.ticks - before.ticks) as f64 / hz / seconds;
        let switches = (after.switches - before.switches) as f64 / seconds;
        eprintln!(
            "active={active}: CPU={:.2}%, main-thread switches/s={switches:.1}, RSS={} KiB",
            cpu * 100.,
            after.rss_kib
        );
        // Two percent plus one clock tick tolerates coarse /proc accounting and shared CI hosts.
        assert!(
            cpu <= 0.02 + 1.0 / hz / seconds,
            "idle CPU exceeded budget: {:.2}%",
            cpu * 100.
        );
        let limit = if active { 60. } else { 20. };
        assert!(
            switches <= limit,
            "idle main thread woke {switches:.1} times/s (budget {limit})"
        );
    }
    Ok(())
}

// proc_taskinfo reports CPU time in Mach ticks, whose duration varies by CPU.
#[cfg(target_os = "macos")]
#[allow(
    deprecated,
    reason = "libc exposes the platform timebase without an extra Mach dependency"
)]
fn cpu_seconds(ticks: u64) -> f64 {
    let mut timebase = libc::mach_timebase_info { numer: 0, denom: 0 };
    assert_eq!(unsafe { libc::mach_timebase_info(&mut timebase) }, 0);
    ticks as f64 * f64::from(timebase.numer) / f64::from(timebase.denom) / 1e9
}

#[test]
fn idle_prompt_waits_for_terminal_input() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    check_idle_budget(&mut app, false)?;
    app.write("echo PROMPT_AWAKE\r")?;
    app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "PROMPT_AWAKE")
            && settled_prompt_is_visible(bytes)
    })?;
    app.exit()
}

#[test]
fn shell_forwarder_waits_for_terminal_input() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    app.write("printf 'WAIT_%s\\n' READY; read value; echo GOT_$value\r")?;
    app.wait_until(|bytes| screen_rows(bytes).iter().any(|row| row == "WAIT_READY"))?;
    check_idle_budget(&mut app, false)?;
    app.write("awake\r")?;
    app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "GOT_awake") && settled_prompt_is_visible(bytes)
    })?;
    app.exit()
}

#[test]
fn performance_idle_after_large_shell_output() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    app.write("seq 1 8000\r")?;
    app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "8000") && settled_prompt_is_visible(bytes)
    })?;
    check_idle_budget(&mut app, false)?;
    app.write("echo AFTER_OUTPUT\r")?;
    app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "AFTER_OUTPUT")
            && settled_prompt_is_visible(bytes)
    })?;
    app.exit()
}

#[test]
fn performance_waiting_for_provider_does_not_busy_poll() -> io::Result<()> {
    let (home, held) = held_json_fixture()?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("/ask held question\r")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    app.wait_until(|bytes| waiting_spinner_row(bytes).is_some())?;
    check_idle_budget(&mut app, true)?;
    app.write("NEXT_DRAFT")?;
    app.wait_until(|bytes| screen_text(bytes).contains("NEXT_DRAFT"))?;
    app.write("\x03")?;
    app.wait_until(|bytes| {
        waiting_spinner_row(bytes).is_none() && screen_text(bytes).contains("NEXT_DRAFT")
    })?;
    app.write(&"\x7f".repeat("NEXT_DRAFT".len()))?;
    drop(held);
    app.exit()
}

fn check_rss_growth(pid: u32, baseline: u64, scenario: &str) -> io::Result<()> {
    let rss = rss_kib(pid)?;
    let retained = rss.saturating_sub(baseline);
    eprintln!("{scenario}: RSS={rss} KiB, baseline={baseline} KiB, growth={retained} KiB");
    assert!(
        retained < 50 * 1024,
        "{scenario} grew RSS by {retained} KiB (budget 50 MiB)"
    );
    Ok(())
}

#[test]
fn performance_two_mb_shell_output_stays_within_rss_budget() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let pid = app.child.process_id().expect("application PID");
    let baseline = rss_kib(pid)?;
    app.write("python3 -c \"[print('z'*200000) for _ in range(10)]; print('MEMORY_DONE')\"\r")?;
    app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "MEMORY_DONE")
            && settled_prompt_is_visible(bytes)
    })?;
    assert!(app.child.try_wait()?.is_none());
    check_rss_growth(pid, baseline, "2 MB shell output")?;
    check_idle_budget(&mut app, false)?;
    app.exit()
}

#[test]
fn performance_many_short_shell_lines_stay_within_rss_budget() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let pid = app.child.process_id().expect("application PID");
    let baseline = rss_kib(pid)?;
    app.write("printf 'FLOOD_%s\\n' START; yes | head -n 100000; printf 'FLOOD_%s\\n' DONE\r")?;
    let output = app.wait_until(|bytes| {
        let tail = &bytes[bytes.len().saturating_sub(4096)..];
        tail.ends_with(b"\x1b[?25h")
            && find_bytes(tail, b"FLOOD_DONE").is_some()
            && settled_prompt_is_visible(tail)
    })?;
    // Count only the original stream, excluding command echo and prompt redraws.
    let start = find_bytes(&output, b"FLOOD_START").expect("missing flood start");
    let end = find_bytes(&output, b"FLOOD_DONE").expect("missing flood end");
    let mut lines = output[start..end].split_inclusive(|&byte| byte == b'\n');
    lines.next(); // FLOOD_START
    let mut count = 0;
    for line in lines {
        // Under backpressure a macOS PTY can emit an extra CR before LF.
        assert!(
            line == b"y\r\n" || (cfg!(target_os = "macos") && line == b"y\r\r\n"),
            "unexpected bytes after {count} short lines: {:?}",
            &line[..line.len().min(32)]
        );
        count += 1;
    }
    assert_eq!(count, 100_000, "short lines received through the PTY");
    check_rss_growth(pid, baseline, "100,000 short lines")?;
    app.exit()
}

#[cfg(target_os = "linux")]
fn workspace_resources(pid: u32) -> io::Result<(usize, usize)> {
    let count = |dir| fs::read_dir(format!("/proc/{pid}/{dir}")).map(Iterator::count);
    Ok((count("task")?, count("fd")?))
}

#[cfg(target_os = "macos")]
fn workspace_resources(pid: u32) -> io::Result<(usize, usize)> {
    let mut fds = [std::mem::MaybeUninit::<libc::proc_fdinfo>::uninit(); 512];
    // SAFETY: proc_pidinfo receives a writable array and its size in bytes.
    // Only the number of bytes written is used.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            std::mem::size_of_val(&fds) as i32,
        )
    };
    if bytes <= 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        sample(pid)?.pti_threadnum as usize,
        bytes as usize / size_of::<libc::proc_fdinfo>(),
    ))
}

#[test]
fn repeated_workspace_switches_release_threads_files_and_shell_sessions() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let pid = app.child.process_id().unwrap();
    let created = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", &app.home)
        .args(["--create-workspace", "work"])
        .output()?;
    assert!(created.status.success(), "{created:?}");
    let cycle = |app: &mut ApplicationPty| -> io::Result<()> {
        for (name, prompt) in [
            ("work", "tester [work] theseus-shell>"),
            ("default", "tester theseus-shell>"),
        ] {
            let offset = app.transcript_len();
            app.write(&format!("/workspace {name}\r"))?;
            app.wait_until(|b| screen_text(&b[offset..]).trim_end().ends_with(prompt))?;
        }
        Ok(())
    };
    cycle(&mut app)?;
    let (threads, files) = workspace_resources(pid)?;
    let baseline = rss_kib(pid)?;
    for _ in 0..6 {
        cycle(&mut app)?;
    }
    check_idle_budget(&mut app, false)?;
    let (after_threads, after_files) = workspace_resources(pid)?;
    assert!(
        after_threads <= threads + 2,
        "threads: {threads} -> {after_threads}"
    );
    assert!(
        after_files <= files + 3,
        "open files: {files} -> {after_files}"
    );
    check_rss_growth(pid, baseline, "workspace switching")?;
    app.exit()
}
