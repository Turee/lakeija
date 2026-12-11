//! Starting a program that may have just been written.
//!
//! A program file that some process still holds open for writing cannot be
//! executed: `execve` fails with `ETXTBSY` ("Text file busy"). In a process
//! with several threads that happens without any fault of the caller: one
//! thread writes the script while another forks, and the child holds the
//! write descriptor until its own `exec`. The condition ends within
//! milliseconds, so a spawn that meets it is tried again.

use std::io;
use std::time::Duration;

/// How many times a spawn is tried in all.
const ATTEMPTS: u32 = 8;
/// The wait before the second try. It doubles after each failed try.
const FIRST_BACKOFF: Duration = Duration::from_millis(5);

/// `error` is `ETXTBSY`.
pub fn is_text_file_busy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ETXTBSY)
}

/// Spawn with `spawn`, and spawn again after a short wait while it fails with
/// `ETXTBSY`. Any other error, and the last `ETXTBSY`, is returned.
pub async fn retrying<T>(mut spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut backoff = FIRST_BACKOFF;
    let mut attempt = 1;
    loop {
        match spawn() {
            Err(error) if is_text_file_busy(&error) && attempt < ATTEMPTS => {
                tokio::time::sleep(backoff).await;
                backoff *= 2;
                attempt += 1;
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> io::Error {
        io::Error::from_raw_os_error(libc::ETXTBSY)
    }

    #[tokio::test]
    async fn a_busy_spawn_is_tried_again() {
        let mut tries = 0;
        let got = retrying(|| {
            tries += 1;
            if tries < 4 { Err(busy()) } else { Ok(tries) }
        })
        .await
        .unwrap();
        assert_eq!(got, 4);
    }

    #[tokio::test]
    async fn another_error_is_returned_at_once() {
        let mut tries = 0;
        let error = retrying(|| -> io::Result<()> {
            tries += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        })
        .await
        .unwrap_err();
        assert_eq!(tries, 1);
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn a_spawn_that_stays_busy_gives_up() {
        let mut tries = 0;
        let error = retrying(|| -> io::Result<()> {
            tries += 1;
            Err(busy())
        })
        .await
        .unwrap_err();
        assert_eq!(tries, ATTEMPTS);
        assert!(is_text_file_busy(&error));
    }
}
