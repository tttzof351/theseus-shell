//! Real download meters overwrite one terminal row with carriage returns.
use super::*;
use std::io::{BufRead, BufReader};

const CURL: &str = "curl -q --noproxy '*' --progress-bar -o out";
const WGET: &str =
    "wget --no-config --no-proxy -q --show-progress --progress=bar:force:noscroll -O out";

#[test]
fn curl_progress_replaces_one_row() -> io::Result<()> {
    download(CURL, "curl", "50.0%", "100.0%", false)
}

#[test]
fn wget_progress_replaces_one_row() -> io::Result<()> {
    download(WGET, "wget", "50%", "100%", false)
}

#[test]
fn ctrl_c_interrupts_curl() -> io::Result<()> {
    download(CURL, "curl-interrupt", "50.0%", "100.0%", true)
}

#[test]
fn ctrl_c_interrupts_wget() -> io::Result<()> {
    download(WGET, "wget-interrupt", "50%", "100%", true)
}

fn download(client: &str, name: &str, half: &str, full: &str, interrupt: bool) -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();
    // Exercise the scrollback cutoff and progress bar within the same lease.
    app.write(&format!(
        "seq 1 10000; printf 'BEGIN_%s\\n' BAR; LC_ALL=C {client} http://{}/data\r",
        listener.local_addr()?
    ))?;
    let start = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && start.elapsed() < WAIT_TIMEOUT => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                return Err(io::Error::other(format!(
                    "{name}: {e}\n{}",
                    screen_text(&app.transcript())
                )));
            }
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(WAIT_TIMEOUT))?;
    stream.set_write_timeout(Some(WAIT_TIMEOUT))?;
    for line in BufReader::new(&stream).lines() {
        if line?.is_empty() {
            break;
        }
    }
    let body = [vec![b'a'; 256 * 1024], vec![b'b'; 256 * 1024]].concat();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body[..body.len() / 2])?;
    // Synchronize on a real meter update instead of guessing the client's refresh rate.
    let partial = app.wait_until(|bytes| find_bytes(bytes, half.as_bytes()).is_some())?;
    assert!(screen_text(&partial).contains(half));
    trace.checkpoint(partial.len(), "half");
    if interrupt {
        app.write("\x03")?;
        assert_eq!(stream.read(&mut [0])?, 0, "{name} kept the connection open");
    } else {
        stream.write_all(&body[body.len() / 2..])?;
    }
    drop(stream);
    let done = app.wait_until(|bytes| {
        let tail = &bytes[partial.len()..];
        tail.ends_with(b"\x1b[?25h") && settled_prompt_is_visible(tail)
    })?;
    let rows = terminal_history_rows(&done);
    let meter = if interrupt { half } else { full };
    let bar = rows
        .iter()
        .position(|row| row.contains(meter))
        .expect("progress row");
    assert_eq!(rows[bar - 1], "BEGIN_BAR");
    assert_eq!(rows[bar + 1], "tester theseus-shell>");
    assert_eq!(rows.iter().filter(|row| row.contains('%')).count(), 1);
    if !interrupt {
        assert!(
            fs::read(cwd.join("out"))? == body,
            "{name}: incorrect file contents"
        );
    }
    trace.checkpoint(done.len(), "returned");
    app.write("printf 'AFTER_%s\\n' DOWNLOAD\r")?;
    let next = app.wait_until(|bytes| {
        let tail = &bytes[done.len()..];
        tail.ends_with(b"\x1b[?25h")
            && find_bytes(tail, b"AFTER_DOWNLOAD").is_some()
            && settled_prompt_is_visible(tail)
    })?;
    trace.checkpoint(next.len(), "next");
    trace.export(name, &next)?;
    app.exit()
}
