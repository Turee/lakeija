//! The command bridge: each host command of the run is an executable in the
//! jail that calls the host command in the harness.
//!
//! A call, by the bridge script in the jail:
//! 1. makes a request directory `rpc/req.XXXXXXXX` and writes the command's
//!    name, its arguments NUL-separated, `$PWD`, and stdin when stdin is a pipe
//!    or a regular file;
//! 2. makes a reply FIFO in it and opens it read-write, so the harness never
//!    blocks on it;
//! 3. writes `call <dir>` to the request FIFO `rpc/requests`, and waits for a
//!    line on the reply FIFO;
//! 4. writes the `stdout` and `stderr` files to its own streams and exits
//!    with `code`.
//!
//! When the host command ends the script (`finish`), the reply is `end`: the
//! script writes the output, says `flushed <dir>` on the request FIFO and
//! waits; the harness then kills the jail, so the rest of the model's
//! command never runs.
//!
//! The model can write `rpc/` too, so the harness trusts nothing in it: it
//! reads and writes there without following symlinks.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use lakeija_agent::shell::{CommandResult, HostCommand, HostCommandOutput, HostContext};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::{JoinHandle, JoinSet};

use super::files::HostFiles;

/// The request FIFO's name in `rpc/`.
const REQUESTS: &str = "requests";

/// The exit code of a call the bridge itself could not make.
const BRIDGE_FAILED: i32 = 126;

/// Whether `name` can be a bridge executable: a plain file name that needs
/// no quoting.
pub(super) fn bridgeable(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// Write one bridge script per name into `bin`.
pub(super) fn write_scripts(
    bin: &Path,
    names: &[&str],
    bash: &Path,
    path: &str,
    rpc: &str,
) -> std::io::Result<()> {
    for name in names {
        let script = format!(
            r#"#!{bash}
# lakeija's bridge to the host command `{name}`.
PATH={path}
d=$(mktemp -d {rpc}/req.XXXXXXXX) || exit {BRIDGE_FAILED}
printf '%s' '{name}' > "$d/name"
if [ $# -gt 0 ]; then printf '%s\0' "$@"; fi > "$d/args"
printf '%s' "$PWD" > "$d/cwd"
if [ -p /dev/stdin ] || [ -f /dev/stdin ]; then cat > "$d/stdin"; fi
mkfifo "$d/reply" && exec 3<>"$d/reply" || exit {BRIDGE_FAILED}
printf 'call %s\n' "${{d##*/}}" > {rpc}/{REQUESTS}
read -r answer <&3
cat "$d/stdout"
cat "$d/stderr" >&2
code=$(< "$d/code")
if [ "$answer" = end ]; then
  printf 'flushed %s\n' "${{d##*/}}" > {rpc}/{REQUESTS}
  read -r answer <&3
fi
rm -rf "$d"
exit "$code"
"#,
            bash = bash.display(),
        );
        let file = bin.join(name);
        std::fs::write(&file, script)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The harness's side of the bridge, serving until dropped.
pub(super) struct Bridge {
    server: JoinHandle<()>,
}

impl Drop for Bridge {
    /// Stops the server and every call in flight.
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// What a call needs.
struct Served {
    rpc: PathBuf,
    commands: HashMap<String, Arc<dyn HostCommand>>,
    files: HostFiles,
    /// Calls that ended the script, by request directory, with their code.
    ending: Mutex<HashMap<String, i32>>,
    /// Told the code of a call that ended the script, once its output is out.
    ended: UnboundedSender<i32>,
}

/// Make the request FIFO in `rpc` and serve the calls of `commands` (the last
/// of a name wins) over it.
pub(super) fn serve(
    rpc: &Path,
    commands: &[Arc<dyn HostCommand>],
    files: HostFiles,
    ended: UnboundedSender<i32>,
) -> std::io::Result<Bridge> {
    let fifo = rpc.join(REQUESTS);
    make_fifo(&fifo)?;
    // Read-write, so it never sees the end of input between callers.
    let receiver = pipe::OpenOptions::new()
        .read_write(true)
        .open_receiver(&fifo)?;
    let served = Arc::new(Served {
        rpc: rpc.to_owned(),
        commands: commands
            .iter()
            .map(|command| (command.name().to_owned(), command.clone()))
            .collect(),
        files,
        ending: Mutex::default(),
        ended,
    });
    let server = tokio::spawn(async move {
        let mut lines = BufReader::new(receiver).lines();
        // Dropped with the server: aborts the calls in flight.
        let mut calls = JoinSet::new();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if let Some(dir) = line.strip_prefix("call ") {
                            calls.spawn(call(served.clone(), dir.to_owned()));
                        } else if let Some(dir) = line.strip_prefix("flushed ") {
                            let code = served
                                .ending
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .remove(dir);
                            if let Some(code) = code {
                                let _ = served.ended.send(code);
                            }
                        }
                    }
                    _ => break,
                },
                Some(_) = calls.join_next(), if !calls.is_empty() => {}
            }
        }
    });
    Ok(Bridge { server })
}

fn make_fifo(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("a NUL in the path"))?;
    // SAFETY: `name` is a valid NUL-terminated path for the call's duration.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Read `path`, refusing a symlink in its last place.
pub(super) fn read_no_follow(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Write a new file at `path`, never through something already there.
pub(super) fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)?
        .write_all(bytes)
}

/// Serve one call from the request directory `dir`.
async fn call(served: Arc<Served>, dir: String) {
    let valid = dir.starts_with("req.") && !dir.contains('/');
    let path = served.rpc.join(&dir);
    if !valid || !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let output = match request(&path) {
        Ok((name, args, cwd, stdin)) => match served.commands.get(&name) {
            Some(command) => {
                command
                    .run_in(
                        HostContext::new(&cwd, &served.files),
                        &args,
                        stdin.as_deref(),
                    )
                    .await
            }
            None => CommandResult::error(format!("{name}: not a host command\n"), 127).into(),
        },
        Err(error) => {
            CommandResult::error(format!("lakeija bridge: {error}\n"), BRIDGE_FAILED).into()
        }
    };
    let HostCommandOutput { result, end_script } = output;
    let written = write_new(&path.join("stdout"), result.stdout.as_bytes())
        .and_then(|()| write_new(&path.join("stderr"), result.stderr.as_bytes()))
        .and_then(|()| write_new(&path.join("code"), result.exit_code.to_string().as_bytes()));
    if written.is_err() {
        return;
    }
    if end_script {
        served
            .ending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(dir, result.exit_code);
    }
    let reply = path.join("reply");
    if !std::fs::symlink_metadata(&reply).is_ok_and(|meta| {
        use std::os::unix::fs::FileTypeExt;
        meta.file_type().is_fifo()
    }) {
        return;
    }
    // The script holds the FIFO open; if it is gone, nobody waits.
    if let Ok(mut sender) = pipe::OpenOptions::new().open_sender(&reply) {
        let answer: &[u8] = if end_script { b"end\n" } else { b"ok\n" };
        let _ = sender.write_all(answer).await;
    }
}

type Request = (String, Vec<String>, String, Option<String>);

/// The name, arguments, working directory and stdin of the call in `dir`.
fn request(dir: &Path) -> std::io::Result<Request> {
    let text = |name: &str| -> std::io::Result<String> {
        Ok(String::from_utf8_lossy(&read_no_follow(&dir.join(name))?).into_owned())
    };
    let name = text("name")?;
    let cwd = text("cwd")?;
    let raw = read_no_follow(&dir.join("args"))?;
    let mut args: Vec<String> = raw
        .split(|byte| *byte == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    // Each argument ends with a NUL: the last piece is empty.
    args.pop();
    let stdin = match read_no_follow(&dir.join("stdin")) {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok((name, args, cwd, stdin))
}
