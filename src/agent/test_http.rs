//! Loopback HTTP fixture for checking JSON bodies and authentication headers.
use std::{
    fs,
    io::Read,
    net::{TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

/// Give a loopback provider a known catalog regardless of the developer's cwd or HOME.
pub(super) fn install_skill(config: &mut super::AgentConfig, root: &Path) {
    let dir = root.join("skills/review");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: review\ndescription: REVIEW_FIXTURE\n---\nPRIVATE_BODY\n",
    )
    .unwrap();
    config.skills.project_dirs.clear();
    config.skills.global_dirs = vec![root.join("skills").canonicalize().unwrap()];
}

pub(super) fn receive(listener: &TcpListener) -> (TcpStream, String, String) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        headers.push(byte[0]);
    }
    let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
    let size = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; size];
    stream.read_exact(&mut body).unwrap();
    (stream, headers, String::from_utf8(body).unwrap())
}
