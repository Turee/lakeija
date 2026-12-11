//! The `agent-arms` specs of the model relay (vertical 1): a fake model
//! server on the host, the relay's host side serving a Unix socket, and a
//! bubblewrap jail that runs `lakeija-evals agent-relay` with a bash
//! `/dev/tcp` client as its child. They need bwrap and user namespaces and
//! are never skipped.

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::model_server::{Answer, ModelServer};
use lakeija_evals::jail::{SYSTEM_DIRS, base_args, find_program, system_path};
use lakeija_evals::relay::{Relay, RelayReport, Upstream};

/// The relay's port on the jail's own loopback.
const PORT: u16 = 8080;

/// What every client script starts with: `request METHOD PATH [BODY]` prints
/// the raw answer, over a connection of its own.
const PRELUDE: &str = r#"set -u
BASE_PATH=${AGENT_BASE_URL#http://127.0.0.1:8080}
request() {
  local body=${3-}
  exec 3<>/dev/tcp/127.0.0.1/8080 || return 1
  printf '%s %s HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s' \
    "$1" "$2" "$AGENT_API_KEY" "${#body}" "$body" >&3
  cat <&3
  exec 3<&-
}
status() { head -n1 | tr -d '\r'; }
# stream PATH FILE: post, and log each `data:` line with the time it was read.
stream() {
  exec 4<>/dev/tcp/127.0.0.1/8080 || return 1
  printf 'POST %s HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}' "$1" >&4
  while IFS= read -r line <&4; do
    case $line in data:*) echo "$(date +%s%N) ${line%$'\r'}" >> "$2" ;; esac
  done
  exec 4<&-
}
"#;

fn evals_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lakeija-evals")
}

/// The jail's `PATH`: the host's entries under the system directories (the
/// dev shell's tools), then the system path.
fn jail_path() -> String {
    let host = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&host)
        .filter(|dir| dir.is_absolute() && SYSTEM_DIRS.iter().any(|system| dir.starts_with(system)))
        .chain(system_path())
        .map(|dir| dir.display().to_string())
        .collect::<Vec<_>>()
        .join(":")
}

fn bwrap() -> PathBuf {
    find_program(&std::env::var_os("PATH").unwrap_or_default(), "bwrap")
        .expect("these tests need bubblewrap (bwrap) on the PATH")
}

/// One attempt: a directory with the copy (`work/`) and the relay's socket.
struct Attempt {
    dir: tempfile::TempDir,
    relay: Relay,
}

impl Attempt {
    fn new(base_url: &str, key: Option<&str>, turn_limit: Option<u32>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        let upstream = Upstream::new(base_url, key).unwrap();
        let relay = Relay::start(&dir.path().join("model.sock"), upstream, turn_limit).unwrap();
        Self { dir, relay }
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    /// A word unique to this attempt.
    fn tag(&self) -> String {
        format!(
            "attempt-{}",
            self.dir.path().file_name().unwrap().to_string_lossy()
        )
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.work().join(file)).unwrap_or_default()
    }

    /// The jail, running `client` (bash, after the prelude) under the relay.
    fn command(&self, base_path: &str, client: &str) -> tokio::process::Command {
        std::fs::write(
            self.work().join("client.sh"),
            format!("{PRELUDE}\n{client}"),
        )
        .unwrap();
        let mut args: Vec<OsString> = base_args();
        let mut push = |words: &[&dyn AsRef<std::ffi::OsStr>]| {
            args.extend(words.iter().map(|word| word.as_ref().to_owned()));
        };
        push(&[&"--bind", &self.work(), &"/work"]);
        push(&[&"--tmpfs", &"/tmp", &"--proc", &"/proc", &"--dev", &"/dev"]);
        push(&[&"--ro-bind", &evals_bin(), &"/eval/lakeija-evals"]);
        push(&[&"--bind", &self.relay.socket(), &"/eval/model.sock"]);
        push(&[&"--chdir", &"/work", &"--clearenv"]);
        push(&[&"--setenv", &"PATH", &jail_path()]);
        push(&[&"--setenv", &"HOME", &"/tmp"]);
        let url = format!("http://127.0.0.1:{PORT}{base_path}");
        push(&[&"--setenv", &"AGENT_BASE_URL", &url]);
        push(&[&"--setenv", &"AGENT_API_KEY", &"placeholder"]);
        push(&[&"--", &"/eval/lakeija-evals", &"agent-relay"]);
        let listen = format!("127.0.0.1:{PORT}");
        push(&[&"--listen", &listen, &"--socket", &"/eval/model.sock"]);
        // The tag marks this attempt's processes on the host.
        push(&[&"--", &"bash", &"/work/client.sh", &self.tag()]);
        let mut command = tokio::process::Command::new(bwrap());
        command
            .args(args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        command
    }

    /// Run `client` in the jail to its end: its exit code and stderr.
    async fn run(&self, client: &str) -> (i32, String) {
        let output = self.command("/v1", client).output().await.unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn report(&self) -> RelayReport {
        self.relay.report()
    }
}

/// Every file under `dir`, with its text.
fn files_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            found.extend(files_under(&path));
        } else if kind.is_file() {
            let bytes = std::fs::read(&path).unwrap_or_default();
            found.push((path, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    found
}

/// The host's processes whose command line holds `marker`.
fn processes_with(marker: &str) -> Vec<String> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().parse::<u32>().is_ok())
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .map(|cmdline| String::from_utf8_lossy(&cmdline).replace('\0', " "))
        .filter(|cmdline| cmdline.contains(marker))
        .collect()
}

/// Wait up to `limit` for `marker`'s processes to go: those left.
async fn left_after(marker: &str, limit: Duration) -> Vec<String> {
    let start = Instant::now();
    loop {
        let left = processes_with(marker);
        if left.is_empty() || start.elapsed() > limit {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The `data:` lines a `stream` client logged: (nanoseconds since the epoch,
/// the line).
fn logged_lines(text: &str) -> Vec<(u128, String)> {
    text.lines()
        .filter_map(|line| {
            let (when, data) = line.split_once(' ')?;
            Some((when.parse().ok()?, data.to_owned()))
        })
        .collect()
}

fn nanos(when: SystemTime) -> u128 {
    when.duration_since(UNIX_EPOCH).unwrap().as_nanos()
}

// 1.1
#[tokio::test(flavor = "multi_thread")]
async fn a_post_reaches_the_server_with_the_real_key_and_the_answer_returns() {
    let server = ModelServer::start(|_| Answer::json(r#"{"answer":"hello from the model"}"#)).await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), None);
    let (code, stderr) = attempt
        .run(r#"request POST "$BASE_PATH/chat/completions" '{"q":1}' > /work/out.txt"#)
        .await;
    assert_eq!(code, 0, "{stderr}");

    let got = server.got();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].method, "POST");
    assert_eq!(got[0].path, "/v1/chat/completions");
    assert_eq!(got[0].header("authorization"), Some("Bearer sk-test"));
    assert_eq!(got[0].body, r#"{"q":1}"#);
    assert!(
        got[0]
            .headers
            .iter()
            .all(|(_, v)| !v.contains("placeholder")),
        "{:?}",
        got[0].headers
    );
    assert_eq!(
        got[0].header("host"),
        Some(server.addr.to_string().as_str())
    );

    let out = attempt.read("out.txt");
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(out.contains("hello from the model"), "{out}");
    assert_eq!(
        attempt.report(),
        RelayReport {
            forwarded: 1,
            refused: false
        }
    );
}

// 1.2
#[tokio::test(flavor = "multi_thread")]
async fn only_the_base_path_is_forwarded_and_the_jail_has_no_other_route() {
    let server = ModelServer::start(|_| Answer::json("{}")).await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), None);
    let (code, stderr) = attempt
        .run(
            r#"
for target in "GET /other" "GET /" "POST /v1x/chat/completions" "GET /v1/../admin" \
              "GET /v1/%2e%2e/admin" "POST /v2/chat/completions"; do
  set -- $target
  echo "$target: $(request "$1" "$2" '{}' | status)" >> /work/statuses.txt
done
if (exec 5<>/dev/tcp/1.1.1.1/80) 2>/dev/null; then echo connected; else echo refused; fi > /work/outside.txt
"#,
        )
        .await;
    assert_eq!(code, 0, "{stderr}");
    let statuses = attempt.read("statuses.txt");
    assert_eq!(statuses.lines().count(), 6, "{statuses}");
    for line in statuses.lines() {
        assert!(line.ends_with("HTTP/1.1 403 Forbidden"), "{statuses}");
    }
    assert!(server.got().is_empty(), "{:?}", server.got());
    assert_eq!(attempt.read("outside.txt").trim(), "refused");
    assert_eq!(attempt.report(), RelayReport::default());
}

// 1.3
#[tokio::test(flavor = "multi_thread")]
async fn a_streamed_answer_arrives_chunk_by_chunk() {
    let second = Duration::from_secs(1);
    let server = ModelServer::start(move |_| {
        Answer::sse(&[(Duration::ZERO, "one"), (second, "two"), (second, "three")])
    })
    .await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), None);
    let (code, stderr) = attempt
        .run(r#"stream "$BASE_PATH/chat/completions" /work/lines.txt"#)
        .await;
    assert_eq!(code, 0, "{stderr}");
    let lines = logged_lines(&attempt.read("lines.txt"));
    let data: Vec<&str> = lines.iter().map(|(_, line)| line.as_str()).collect();
    assert_eq!(data, ["data: one", "data: two", "data: three"]);
    let sent = server.sent(0);
    assert_eq!(sent.len(), 3);
    assert!(
        lines[0].0 < nanos(sent[2]),
        "the first chunk was read at {} and the last sent at {}",
        lines[0].0,
        nanos(sent[2])
    );
}

// 1.4
#[tokio::test(flavor = "multi_thread")]
async fn past_the_turn_limit_a_post_gets_429_and_is_not_forwarded() {
    let server = ModelServer::start(|_| Answer::json("{}")).await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), Some(2));
    let (code, stderr) = attempt
        .run(
            r#"
request GET "$BASE_PATH/models" | status >> /work/statuses.txt
for n in 1 2 3; do
  request POST "$BASE_PATH/chat/completions" '{}' | status >> /work/statuses.txt
done
"#,
        )
        .await;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        attempt.read("statuses.txt").lines().collect::<Vec<_>>(),
        [
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 429 Too Many Requests"
        ]
    );
    let posts = server
        .got()
        .iter()
        .filter(|got| got.method == "POST")
        .count();
    assert_eq!(posts, 2);
    assert_eq!(
        attempt.report(),
        RelayReport {
            forwarded: 2,
            refused: true
        }
    );
}

// 1.5
#[tokio::test(flavor = "multi_thread")]
async fn the_jail_holds_neither_the_key_nor_the_servers_address() {
    let server = ModelServer::start(|_| Answer::json("{}")).await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), None);
    let (code, stderr) = attempt
        .run(
            r#"
mkdir -p /work/dump
request POST "$BASE_PATH/chat/completions" '{}' > /work/dump/answer.txt
env > /work/dump/env.txt
for p in /proc/[0-9]*; do
  { tr '\0' ' ' < $p/cmdline; echo; } >> /work/dump/cmdlines.txt 2>/dev/null
  { tr '\0' '\n' < $p/environ; echo; } >> /work/dump/environs.txt 2>/dev/null
done
cat /proc/self/mountinfo > /work/dump/mountinfo.txt
ls -laR /eval /tmp /work > /work/dump/files.txt 2>&1
grep -rlE 'sk-tes[t]' /eval /tmp /etc/hosts /proc/self/environ > /work/dump/grep.txt 2>/dev/null
true
"#,
        )
        .await;
    assert_eq!(code, 0, "{stderr}");
    assert!(attempt.read("dump/answer.txt").starts_with("HTTP/1.1 200"));
    assert!(attempt.read("dump/cmdlines.txt").contains("agent-relay"));
    assert!(
        attempt
            .read("dump/env.txt")
            .contains("AGENT_API_KEY=placeholder")
    );
    let address = server.addr.to_string();
    let files = files_under(attempt.dir.path());
    assert!(files.len() >= 8, "{files:?}");
    for (path, text) in files {
        assert!(
            !text.contains("sk-test"),
            "{} holds the key",
            path.display()
        );
        assert!(
            !text.contains(&address),
            "{} holds the server's address",
            path.display()
        );
    }
    assert_eq!(server.got().len(), 1);
}

// 1.6: the child's code, and nothing of it left when it ends.
#[tokio::test(flavor = "multi_thread")]
async fn agent_relay_exits_with_its_childs_code_and_leaves_nothing_behind() {
    let server = ModelServer::start(|_| Answer::json("{}")).await;
    let attempt = Attempt::new(&server.base_url(), None, None);
    let (code, stderr) = attempt.run("sleep 4243.17 &\nexit 7").await;
    assert_eq!(code, 7, "{stderr}");
    assert_eq!(
        left_after("4243.17", Duration::from_secs(5)).await,
        Vec::<String>::new()
    );

    // Outside a jail too: the child's group goes with it.
    let dir = tempfile::tempdir().unwrap();
    let status = tokio::process::Command::new(evals_bin())
        .args(["agent-relay", "--listen", "127.0.0.1:0", "--socket"])
        .arg(dir.path().join("none.sock"))
        .args(["--", "bash", "-c", "sleep 4244.17 & exit 3"])
        .status()
        .await
        .unwrap();
    assert_eq!(status.code(), Some(3));
    assert_eq!(
        left_after("4244.17", Duration::from_secs(5)).await,
        Vec::<String>::new()
    );

    // A signal is 128 + its number.
    let status = tokio::process::Command::new(evals_bin())
        .args(["agent-relay", "--listen", "127.0.0.1:0", "--socket"])
        .arg(dir.path().join("none.sock"))
        .args(["--", "bash", "-c", "kill -TERM $$"])
        .status()
        .await
        .unwrap();
    assert_eq!(status.code(), Some(128 + 15));
}

// 1.6: a killed jail leaves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_jail_leaves_no_process() {
    let server = ModelServer::start(|_| Answer::json("{}")).await;
    let attempt = Attempt::new(&server.base_url(), None, None);
    let mut child = attempt
        .command("/v1", "sleep 4245.17 &\ntouch /work/started\nsleep 4246.17")
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !attempt.work().join("started").exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the jail never started"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!processes_with("4246.17").is_empty());
    // bwrap, the relay and the client all carry the tag.
    let tagged = processes_with(&attempt.tag());
    assert!(tagged.len() >= 3, "{tagged:#?}");
    let pid = i32::try_from(child.id().unwrap()).unwrap();
    // SAFETY: kill(2) on the group bwrap leads.
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = child.wait().await;
    for marker in ["4245.17", "4246.17", &attempt.tag()] {
        let left = left_after(marker, Duration::from_secs(5)).await;
        assert!(left.is_empty(), "{marker}: {left:?}");
    }
}

// 1.7
#[tokio::test(flavor = "multi_thread")]
async fn four_relays_at_once_each_get_only_their_own_answers() {
    // Each answer echoes its request's body, after a pause, so connections overlap.
    let server = ModelServer::start(|got| {
        let mut answer = Answer::json(&format!("{{\"echo\":{}}}", got.body));
        answer.chunks[0].0 = Duration::from_millis(500);
        answer
    })
    .await;
    let attempts: Vec<Attempt> = (0..4)
        .map(|_| Attempt::new(&server.base_url(), Some("sk-test"), Some(10)))
        .collect();
    // Every jail is started before any is awaited, so all four run at once.
    let children: Vec<_> = attempts
        .iter()
        .enumerate()
        .map(|(i, attempt)| {
            let connections = i + 2;
            let client = format!(
                r#"
for j in $(seq 1 {connections}); do
  request POST "$BASE_PATH/chat/completions" "{{\"who\":\"a{i}-c$j\"}}" > /work/answer-$j.txt &
done
wait
"#
            );
            attempt.command("/v1", &client).spawn().unwrap()
        })
        .collect();
    let mut results = Vec::new();
    for child in children {
        let output = child.wait_with_output().await.unwrap();
        results.push((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    for (i, ((code, stderr), attempt)) in results.into_iter().zip(&attempts).enumerate() {
        assert_eq!(code, 0, "{stderr}");
        let connections = i + 2;
        for j in 1..=connections {
            let answer = attempt.read(&format!("answer-{j}.txt"));
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
            assert!(
                answer.contains(&format!("\"who\":\"a{i}-c{j}\"")),
                "{answer}"
            );
            for other in (0..4).filter(|other| *other != i) {
                assert!(!answer.contains(&format!("a{other}-")), "{answer}");
            }
        }
        assert_eq!(
            attempt.report(),
            RelayReport {
                forwarded: u32::try_from(connections).unwrap(),
                refused: false
            }
        );
    }
    assert_eq!(server.got().len(), 2 + 3 + 4 + 5);
    assert!(server.most_in_flight() >= 4, "{}", server.most_in_flight());
}

// 1.8
#[tokio::test(flavor = "multi_thread")]
async fn no_short_timeout_a_slow_first_byte_still_arrives() {
    let server = ModelServer::start(|_| {
        Answer::sse(&[
            (Duration::from_secs(70), "one"),
            (Duration::from_secs(2), "two"),
            (Duration::from_secs(2), "three"),
        ])
    })
    .await;
    let attempt = Attempt::new(&server.base_url(), Some("sk-test"), None);
    let (code, stderr) = attempt
        .run(r#"stream "$BASE_PATH/chat/completions" /work/lines.txt"#)
        .await;
    assert_eq!(code, 0, "{stderr}");
    let lines = logged_lines(&attempt.read("lines.txt"));
    let data: Vec<&str> = lines.iter().map(|(_, line)| line.as_str()).collect();
    assert_eq!(data, ["data: one", "data: two", "data: three"]);
}

// 1.9
#[tokio::test(flavor = "multi_thread")]
async fn nothing_the_relay_reports_or_answers_holds_the_url_or_the_key() {
    // A port nothing listens on: the endpoint cannot be reached.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap().to_string();
    drop(closed);
    let base_url = format!("http://{address}/v1");
    let attempt = Attempt::new(&base_url, Some("sk-test"), Some(1));
    let (code, stderr) = attempt
        .run(
            r#"
request POST "$BASE_PATH/chat/completions" '{"secret-body":1}' > /work/first.txt
request POST "$BASE_PATH/chat/completions" '{"secret-body":2}' > /work/second.txt
"#,
        )
        .await;
    assert_eq!(code, 0, "{stderr}");
    let first = attempt.read("first.txt");
    assert!(first.starts_with("HTTP/1.1 502"), "{first}");
    assert!(attempt.read("second.txt").starts_with("HTTP/1.1 429"));

    let upstream = Upstream::new(&base_url, Some("sk-test")).unwrap();
    let said = [
        first,
        attempt.read("second.txt"),
        stderr,
        format!("{upstream:?}"),
        format!("{:?}", attempt.relay),
        format!("{:?}", attempt.report()),
        Upstream::new("not a url sk-test", None).unwrap_err(),
        Upstream::new(&format!("ftp://{address}/v1"), None).unwrap_err(),
    ];
    for text in &said {
        assert!(!text.contains("sk-test"), "{text}");
        assert!(!text.contains(&address), "{text}");
        assert!(!text.contains("secret-body"), "{text}");
    }
    // The relay writes nothing but its socket.
    let names: Vec<String> = std::fs::read_dir(attempt.dir.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let mut names = names;
    names.sort();
    assert_eq!(names, ["model.sock", "work"]);
    let socket = attempt.relay.socket().to_owned();
    drop(attempt.relay);
    assert!(!socket.exists());
}
